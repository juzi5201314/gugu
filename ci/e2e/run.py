#!/usr/bin/env python3
"""在原生宿主上编译并执行 Gugu fixtures，校验退出码与标准输出。"""

import argparse
import difflib
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

FIXTURES = Path(__file__).resolve().parent / "fixtures"
TARGETS = ("x86_64-linux", "x86_64-windows", "aarch64-linux", "aarch64-macos")
CRASH_TIMEOUT = 45
CRASH_OUTPUT_LIMIT = 32 * 1024


def build_case(gugu, target, scratch, name, **options):
    print(f"编译 {name} ({target})", flush=True)
    return subprocess.run(
        [gugu, "build", "--target", target, "--target-dir", scratch,
         "--cache-dir", scratch / "cache", FIXTURES / f"{name}.gg"],
        timeout=180,
        **options,
    )


def run_compile_failure(gugu, target, scratch, name, diagnostic):
    result = build_case(
        gugu, target, scratch, name, check=False,
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
    )
    if result.returncode != 1 or diagnostic.encode("utf-8") not in result.stdout:
        sys.stderr.buffer.write(result.stdout)
        raise SystemExit(f"{name}: 预期编译失败并报告 {diagnostic}")
    suffix = ".exe" if target == "x86_64-windows" else ""
    if (scratch / f"{name}{suffix}").exists():
        raise SystemExit(f"{name}: 编译失败不应生成可执行镜像")
    print(f"通过 {name}: 编译期拒绝，未生成镜像", flush=True)


def crash_output(output, executable):
    """限制失败诊断日志，不能改写原验收的标准输出。"""
    if len(output) > CRASH_OUTPUT_LIMIT:
        half = CRASH_OUTPUT_LIMIT // 2
        output = output[:half] + b"\n[... debugger output truncated ...]\n" + output[-half:]
    return (output.decode("utf-8", errors="replace")
            .replace(str(executable.parent), "<scratch>")
            .replace(str(Path.home()), "<home>"))


def diagnose_darwin_crash(executable, args, env, status, crash_dir):
    """原生信号失败后，仅重跑同一份镜像收集诊断；不得改变原来的验收结果。"""
    notes = [f"\n{executable.name}: Darwin 信号退出 {status}，以下为 LLDB 诊断重现"]
    retained = None
    try:
        with executable.open("rb") as image:
            notes.append(f"SHA256 {hashlib.file_digest(image, 'sha256').hexdigest()}")
    except OSError as error:
        notes.append(f"镜像校验失败: {error.strerror}")
    if crash_dir is not None:
        try:
            crash_dir.mkdir(parents=True, exist_ok=True)
            retained = Path(tempfile.mkdtemp(prefix="crash-", dir=crash_dir))
            partial = retained / ".image.partial"
            shutil.copyfile(executable, partial)
            partial.replace(retained / "image")
        except OSError as error:
            notes.append(f"镜像保留失败: {error.strerror}")

    command = [
        "lldb", "--batch", "--no-lldbinit",
        "-o", "settings set target.disable-aslr false", "-o", "run",
        "-k", "thread list",
        "-k", "register read pc sp x29 x30 x27 x28",
        "-k", "image list -o",
        "-k", "disassemble --pc --count 16",
        "-k", "thread backtrace -c 16",
        "--", executable, *args,
    ]
    output = b""
    try:
        debug = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                               timeout=CRASH_TIMEOUT, check=False, env=env)
        output = debug.stdout or b""
        notes.append(f"LLDB 退出码 {debug.returncode}（不改变原验收失败）")
    except subprocess.TimeoutExpired as error:
        output = error.stdout or b""
        notes.append(f"LLDB 诊断超过 {CRASH_TIMEOUT} 秒")
    except OSError as error:
        notes.append(f"LLDB 无法启动: {error.strerror}")
    notes.append(crash_output(output, executable))
    log = ("\n".join(notes) + "\n").encode("utf-8")
    sys.stderr.buffer.write(log)
    if retained is not None:
        try:
            (retained / "diagnostic.txt").write_bytes(log)
        except OSError as error:
            print(f"诊断保留失败: {error.strerror}", file=sys.stderr)


def run_case(gugu, target, scratch, name, expected_status, inputs=((),), *, env=None, test=None,
             crash_dir=None):
    suffix = ".exe" if target == "x86_64-windows" else ""
    if test is None:
        build_case(gugu, target, scratch, name, check=True)
        executable = scratch / f"{name}{suffix}"
    else:
        subprocess.run(
            [gugu, "build", "--test", test, "--target", target, "--target-dir", scratch,
             "--cache-dir", scratch / "cache"],
            cwd=FIXTURES / name, timeout=180, check=True,
        )
        executable = scratch / target / "tests" / f"{test}{suffix}"
    if os.name != "nt":
        executable.chmod(0o755)

    print(f"执行 {name}", flush=True)
    output = bytearray()
    for args in inputs:
        result = subprocess.run(
            [executable, *args], stdout=subprocess.PIPE, timeout=30, check=False, env=env,
        )
        if result.returncode != expected_status:
            sys.stderr.buffer.write(result.stdout)
            if target == "aarch64-macos" and sys.platform == "darwin" and result.returncode < 0:
                try:
                    diagnose_darwin_crash(executable, args, env, result.returncode, crash_dir)
                except (OSError, RuntimeError, UnicodeError) as error:
                    # 连诊断输出本身失败也不能遮蔽原始信号退出码。
                    try:
                        print(f"Darwin 诊断失败: {type(error).__name__}", file=sys.stderr)
                    except OSError:
                        pass
            raise SystemExit(
                f"{name}: 预期退出码 {expected_status}，实际为 {result.returncode}"
            )
        output.extend(result.stdout)

    expected = (FIXTURES / f"{name}.stdout").read_bytes()
    if output != expected:
        diff = difflib.diff_bytes(
            difflib.unified_diff, expected.splitlines(keepends=True),
            bytes(output).splitlines(keepends=True),
            fromfile=b"expected", tofile=b"actual",
        )
        sys.stderr.buffer.writelines(diff)
        raise SystemExit(f"{name}: 标准输出不一致")
    print(f"通过 {name}: 退出码 {expected_status}，标准输出匹配", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    suffix = ".exe" if os.name == "nt" else ""
    parser.add_argument("gugu", nargs="?", type=Path, default=Path(f"target/debug/gugu{suffix}"))
    parser.add_argument("--target", required=True, choices=TARGETS)
    parser.add_argument("--crash-dir", type=Path, help="保留 Darwin 信号失败的镜像和诊断")
    args = parser.parse_args()
    gugu = args.gugu.resolve()
    with tempfile.TemporaryDirectory(prefix="gugu-e2e-") as directory:
        scratch = Path(directory)
        run_compile_failure(
            gugu, args.target, scratch, "uint_conversion_out_of_range",
            "整数字面量超出目标类型范围",
        )
        run_compile_failure(
            gugu, args.target, scratch, "decimal_leading_zero",
            "禁止前导 0 表示八进制",
        )
        run_compile_failure(
            gugu, args.target, scratch, "missing_numeric_first_digit",
            "二进制数字缺失",
        )
        run_compile_failure(
            gugu, args.target, scratch, "second_decimal_point",
            "数字记号中不能出现两个小数点",
        )
        for name, status in (
            ("hello", 0),
            ("float_constants_copy", 0),
            ("float_constants_add", 0),
            ("float_constants_mul", 0),
            ("float_constants_compare", 0),
            ("uint_max", 0),
            ("uint_high_bit", 0),
            ("sum", 7),
            ("collections", 0),
            ("vec_pack", 0),
            ("deque_clone_pack", 0),
            ("deque_truncate_pack", 0),
            ("smallvec_pack", 0),
            ("path_keys", 0),
            ("path_value_traits", 0),
            ("os_units_batch", 0),
            ("buffered_io", 0),
            ("symbolic_rest", 0),
            ("projected_concat", 0),
            ("net_address_keys", 0),
            ("byte_buffer_writer", 0),
            ("scoped_batch_writes", 0),
            ("io_error_kinds", 0),
            ("reverse_keys", 0),
            ("duration_keys", 0),
            ("time_clones", 0),
            ("time_keys", 0),
            ("system_time_shift", 0),
            ("option_slot", 0),
            ("option_iter", 0),
            ("result_iter", 0),
            ("iter_source_cursors", 0),
            ("repeat_n", 0),
            ("bitset_traits", 0),
            ("bitset_clone_empty_pack", 0),
            ("bitset_algebra", 0),
            ("memory_slots", 0),
            ("bytes_reader", 0),
            ("bytes_reader_value_traits", 0),
            ("bytes_iter_queries", 0),
            ("text_value_traits", 0),
            ("hash_batch", 0),
            ("hash_projected_cursors", 0),
            ("formatting", 0),
            ("channel_negative_capacity", 1),
            ("channel_double_close", 1),
            ("double_panic", 2),
            ("panic_fields", 0),
            ("unwind_values", 0),
            ("closed_receiver", 0),
            ("waiting_receiver", 0),
            ("select_events", 0),
            ("detached_panic", 1),
            ("closed_sender", 0),
            ("mutex_unwind", 0),
            ("select_join", 0),
            ("channel_worker", 0),
            ("channel_fan_in", 0),
            ("async_references", 0),
            ("dyn_receivers", 0),
            ("higher_order_calls", 0),
            ("variadic_storage", 0),
            ("channel_growth", 0),
            ("channel_variants", 0),
            ("async_handles", 0),
            ("wide_arguments", 0),
            ("float_writeback", 0),
            ("primitive_method", 0),
            ("nested_string", 0),
        ):
            run_case(gugu, args.target, scratch, name, status, crash_dir=args.crash_dir)
        run_case(gugu, args.target, scratch, "runtime_config", 0,
                 env={**os.environ, "GUGU_RUNTIME_PROCS": "2"}, crash_dir=args.crash_dir)
        run_case(gugu, args.target, scratch, "panic_tests", 1, test="sp", crash_dir=args.crash_dir)
        # 每个分片单独执行，限制单进程分配量，同时覆盖全部 UAX #15 数据。
        inputs = [(path,) for path in sorted(FIXTURES.glob("NormalizationTest.*.utf8"))]
        run_case(gugu, args.target, scratch, "normalization", 0, inputs, crash_dir=args.crash_dir)


if __name__ == "__main__":
    main()
