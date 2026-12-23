"""用进程替身验证 E2E 执行器的判定，不启动编译器或生成程序。"""

from contextlib import redirect_stdout
import errno
import hashlib
import io
from pathlib import Path, PurePosixPath, PureWindowsPath
import subprocess
import tempfile
import unittest
from unittest.mock import Mock, patch

import run


class RunCaseTests(unittest.TestCase):
    def setUp(self):
        self.process = self.enterContext(patch.object(run.subprocess, "run"))
        self.enterContext(patch.object(Path, "chmod"))
        self.expected = self.enterContext(patch.object(Path, "read_bytes", return_value=b"ok\n"))
        self.enterContext(redirect_stdout(io.StringIO()))
        self.enterContext(patch.object(run.sys, "stderr", Mock(buffer=io.BytesIO())))
        self.process.side_effect = [
            subprocess.CompletedProcess([], 0),
            subprocess.CompletedProcess([], 0, stdout=b"ok\n"),
        ]

    def run_case(self, target="x86_64-linux", status=0, inputs=((),), **options):
        run.run_case(Path("gugu"), target, Path("scratch with spaces"), "hello", status, inputs,
                     **options)

    def test_all_targets_select_their_executable(self):
        for target in run.TARGETS:
            with self.subTest(target=target):
                self.process.side_effect = [
                    subprocess.CompletedProcess([], 0),
                    subprocess.CompletedProcess([], 7, stdout=b"ok\n"),
                ]
                self.run_case(target, status=7)
                build, execute = self.process.call_args_list[-2:]
                self.assertEqual(build.args[0][2:4], ["--target", target])
                suffix = ".exe" if target == "x86_64-windows" else ""
                self.assertEqual(execute.args[0], [Path(f"scratch with spaces/hello{suffix}")])
                self.assertEqual(execute.kwargs["timeout"], 30)

    def test_compile_failure_stops_execution(self):
        self.process.side_effect = subprocess.CalledProcessError(2, "gugu")
        with self.assertRaises(subprocess.CalledProcessError):
            self.run_case()
        self.assertEqual(self.process.call_count, 1)
        self.assertTrue(self.process.call_args.kwargs["check"])

    def test_unexpected_exit_status_fails(self):
        with self.assertRaisesRegex(SystemExit, "退出码"):
            self.run_case(status=7)
        self.assertEqual(run.sys.stderr.buffer.getvalue(), b"ok\n")

    def test_darwin_signal_diagnoses_same_image_and_still_fails(self):
        self.enterContext(patch.object(run.sys, "platform", "darwin"))
        self.enterContext(patch.object(Path, "open", return_value=io.BytesIO(b"image")))
        self.process.side_effect = [
            subprocess.CompletedProcess([], 0),
            subprocess.CompletedProcess([], -10, stdout=b"original\r\n"),
            subprocess.CompletedProcess([], 0, stdout=b"debugger exited normally\n"),
        ]
        args = (Path("path with spaces"), "--fixture-argument")
        environment = {"GUGU_RUNTIME_PROCS": "2"}
        with self.assertRaisesRegex(SystemExit, "预期退出码 0，实际为 -10"):
            self.run_case("aarch64-macos", inputs=(args,), env=environment)
        _, execute, debugger = self.process.call_args_list
        command = debugger.args[0]
        self.assertEqual(command[command.index("--") + 1:], execute.args[0])
        self.assertIn("--no-lldbinit", command)
        self.assertIn("--batch", command)
        self.assertIn("register read pc sp x29 x30 x27 x28", command)
        self.assertIn("image list -o", command)
        self.assertIn("disassemble --pc --count 16", command)
        self.assertIn("thread backtrace -c 16", command)
        self.assertEqual(debugger.kwargs["env"], environment)
        self.assertEqual(debugger.kwargs["timeout"], run.CRASH_TIMEOUT)
        self.assertEqual(execute.kwargs["timeout"], 30)
        output = run.sys.stderr.buffer.getvalue()
        self.assertTrue(output.startswith(b"original\r\n"))
        self.assertIn(b"debugger exited normally", output)
        self.assertIn(hashlib.sha256(b"image").hexdigest().encode(), output)

    def test_diagnostic_errors_do_not_replace_original_signal_failure(self):
        self.enterContext(patch.object(run.sys, "platform", "darwin"))
        for failure, expected in (
            (FileNotFoundError(errno.ENOENT, "lldb not found"), b"lldb not found"),
            (subprocess.TimeoutExpired("lldb", run.CRASH_TIMEOUT, output=b"partial"), b"partial"),
        ):
            with self.subTest(failure=failure):
                with patch.object(Path, "open", return_value=io.BytesIO(b"image")):
                    self.process.side_effect = [
                        subprocess.CompletedProcess([], 0),
                        subprocess.CompletedProcess([], -10, stdout=b"original\xff"),
                        failure,
                    ]
                    with self.assertRaisesRegex(SystemExit, "预期退出码 0，实际为 -10"):
                        self.run_case("aarch64-macos")
                output = run.sys.stderr.buffer.getvalue()
                self.assertTrue(output.startswith(b"original\xff"))
                self.assertIn(expected, output)
                run.sys.stderr.buffer.seek(0)
                run.sys.stderr.buffer.truncate()

    def test_only_unexpected_native_darwin_signals_launch_debugger(self):
        for platform, target, status, expected in (
            ("linux", "aarch64-macos", -10, 0),
            ("darwin", "aarch64-linux", -10, 0),
            ("darwin", "aarch64-macos", 1, 0),
            ("darwin", "aarch64-macos", 0, 0),
            ("darwin", "aarch64-macos", -10, -10),
        ):
            with self.subTest(platform=platform, target=target, status=status, expected=expected):
                self.process.reset_mock()
                self.process.side_effect = [
                    subprocess.CompletedProcess([], 0),
                    subprocess.CompletedProcess([], status, stdout=b"ok\n"),
                ]
                with patch.object(run.sys, "platform", platform):
                    if status != expected:
                        with self.assertRaisesRegex(SystemExit, "退出码"):
                            self.run_case(target, status=expected)
                    else:
                        self.run_case(target, status=expected)
                self.assertEqual(self.process.call_count, 2)

    def test_diagnostic_output_error_does_not_replace_original_signal(self):
        self.enterContext(patch.object(run.sys, "platform", "darwin"))
        self.enterContext(patch.object(run, "diagnose_darwin_crash", side_effect=OSError("log")))
        self.process.side_effect = [
            subprocess.CompletedProcess([], 0),
            subprocess.CompletedProcess([], -10, stdout=b"original\n"),
        ]
        with self.assertRaisesRegex(SystemExit, "预期退出码 0，实际为 -10"):
            self.run_case("aarch64-macos")
        self.assertEqual(run.sys.stderr.buffer.getvalue(), b"original\n")

    def test_output_comparison_preserves_line_endings(self):
        self.expected.return_value = b"ok\r\n"
        with self.assertRaisesRegex(SystemExit, "标准输出"):
            self.run_case()

    def test_timeout_fails(self):
        self.process.side_effect = [
            subprocess.CompletedProcess([], 0),
            subprocess.TimeoutExpired("hello", 30),
        ]
        with self.assertRaises(subprocess.TimeoutExpired):
            self.run_case()

    def test_shards_run_separately_and_combine_output(self):
        self.process.side_effect = [
            subprocess.CompletedProcess([], 0),
            subprocess.CompletedProcess([], 0, stdout=b"o"),
            subprocess.CompletedProcess([], 0, stdout=b"k\n"),
        ]
        inputs = [(Path("first shard.utf8"),), (Path("second shard.utf8"),)]
        self.run_case(inputs=inputs)
        executions = self.process.call_args_list[1:]
        self.assertEqual([call.args[0][1:] for call in executions], [list(args) for args in inputs])


class CompileFailureTests(unittest.TestCase):
    def setUp(self):
        self.process = self.enterContext(patch.object(run.subprocess, "run"))
        self.image_exists = self.enterContext(patch.object(Path, "exists", return_value=False))
        self.enterContext(redirect_stdout(io.StringIO()))
        self.enterContext(patch.object(run.sys, "stderr", Mock(buffer=io.BytesIO())))
        self.diagnostic = "整数字面量超出目标类型范围"
        self.process.return_value = subprocess.CompletedProcess(
            [], 1, stdout=self.diagnostic.encode("utf-8"),
        )

    def run_case(self):
        run.run_compile_failure(
            Path("gugu"), "aarch64-macos", Path("scratch"), "invalid", self.diagnostic,
        )

    def test_expected_diagnostic_does_not_execute_an_image(self):
        self.run_case()
        self.assertEqual(self.process.call_count, 1)

    def test_success_or_crash_is_not_a_compile_diagnostic(self):
        for status in (0, -11):
            with self.subTest(status=status):
                self.process.return_value.returncode = status
                with self.assertRaisesRegex(SystemExit, "预期编译失败"):
                    self.run_case()

    def test_unrelated_diagnostic_fails(self):
        self.process.return_value.stdout = b"another error\n"
        with self.assertRaisesRegex(SystemExit, "预期编译失败"):
            self.run_case()
        self.assertEqual(run.sys.stderr.buffer.getvalue(), b"another error\n")

    def test_compile_failure_must_not_emit_an_image(self):
        self.image_exists.return_value = True
        with self.assertRaisesRegex(SystemExit, "不应生成可执行镜像"):
            self.run_case()


class CrashArtifactTests(unittest.TestCase):
    def test_exact_image_retained_before_debugger_even_if_unavailable(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            executable = root / "fixture"
            crash_dir = root / "diagnostics"
            image = b"\x00\xffexact generated image"
            executable.write_bytes(image)

            def unavailable(*args, **kwargs):
                self.assertEqual([path.read_bytes() for path in crash_dir.glob("*/image")], [image])
                raise FileNotFoundError(errno.ENOENT, "lldb not found")

            with patch.object(run.subprocess, "run", side_effect=unavailable), \
                    patch.object(run.sys, "stderr", Mock(buffer=io.BytesIO())):
                run.diagnose_darwin_crash(executable, (), None, -10, crash_dir)
                output = run.sys.stderr.buffer.getvalue()
            self.assertEqual([path.read_bytes() for path in crash_dir.glob("*/diagnostic.txt")],
                             [output])
            self.assertIn(hashlib.sha256(image).hexdigest().encode(), output)
            self.assertIn(b"lldb not found", output)

    def test_diagnostic_output_is_bounded_and_paths_sanitized(self):
        for path_type, root in ((PurePosixPath, "/private/tmp"), (PureWindowsPath, "C:/temp")):
            with self.subTest(path_type=path_type):
                executable = path_type(root) / "gugu-e2e-test" / "fixture"
                home = path_type(root) / "home"
                output = (str(executable).encode() + b"\xff" + b"x" * (run.CRASH_OUTPUT_LIMIT * 2)
                          + str(home / "file").encode())
                with patch.object(Path, "home", return_value=home):
                    text = run.crash_output(output, executable)
                self.assertIn(str(path_type("<scratch>") / "fixture"), text)
                self.assertIn(str(path_type("<home>") / "file"), text)
                self.assertNotIn(str(executable.parent), text)
                self.assertNotIn(str(home), text)
                self.assertIn("truncated", text)
                self.assertLess(len(text), run.CRASH_OUTPUT_LIMIT + 100)
