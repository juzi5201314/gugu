use std::mem::offset_of;

use crate::a64::{decode, inst::RelocKind};
use crate::gir::body::MemoryOrdering::*;
use crate::lir::body::AtomicOp::*;
use crate::runtime::{entry::Rt0Payload, processor};

use super::*;
use AtomicWidth::*;

#[path = "callback_tests.rs"]
mod callback;

#[path = "context_vm_tests.rs"]
mod context_vm;

#[path = "darwin_process_tests.rs"]
mod darwin_process;

#[path = "darwin_vm_tests.rs"]
mod darwin_vm;

#[path = "linux_fd_tests.rs"]
mod linux_fd;

#[path = "linux_process_tests.rs"]
mod linux_process;

#[path = "linux_fd_vm_tests.rs"]
mod linux_vm;

#[path = "linux_net_tests.rs"]
mod linux_net;
#[path = "linux_resolver_tests.rs"]
mod linux_resolver;

#[path = "linux_vm_tests.rs"]
mod linux_memory;

#[path = "runtime_tests.rs"]
mod runtime;

fn instructions(fragment: &Fragment) -> Vec<Inst> {
    let (words, remainder) = fragment.bytes.as_chunks::<4>();
    assert!(remainder.is_empty());
    words
        .iter()
        .map(|bytes| {
            let word = u32::from_le_bytes(*bytes);
            let instruction = decode::decode(word).unwrap();
            assert_eq!(encode::encode(&instruction).unwrap().word, word);
            instruction
        })
        .collect()
}

fn at(code: &[Inst], offset: u32) -> &Inst {
    &code[offset as usize / 4]
}

fn form(instruction: &Inst) -> &str {
    table::get(instruction.form).unwrap().key
}

fn memory(code: &[Inst], kind: &str, value: Reg, base: Reg, offset: usize) -> bool {
    let operands = [reg(value), mem(base, AddressMode::Unsigned(offset as i64))];
    code.iter()
        .any(|inst| form(inst) == kind && inst.operands == operands)
}

fn target(code: &[Inst], offset: u32) -> u32 {
    let displacement = at(code, offset)
        .operands
        .iter()
        .find_map(|op| match op {
            Operand::Target(Target::Offset(displacement)) => Some(*displacement),
            _ => None,
        })
        .unwrap();
    u32::try_from(i64::from(offset) + displacement).unwrap()
}

#[test]
fn darwin_net_dispatch_uses_the_darwin_socket_and_poller_abi() {
    use crate::{NativeImport, macho::LIB_SYSTEM};

    let methods = [
        (0, "socket", 3),
        (1, "setsockopt", 5),
        (2, "bind", 3),
        (3, "listen", 2),
        (4, "accept", 3),
        (5, "getsockname", 3),
        (6, "getpeername", 3),
        (7, "close", 1),
        (8, "kqueue", 0),
        (9, "kevent", 6),
        (10, "poll", 3),
        (21, "connect", 3),
        (22, "shutdown", 2),
        (23, "getsockopt", 5),
        (24, "recvfrom", 6),
        (25, "sendto", 6),
        (26, "fcntl", 2),
        (27, "recvmsg", 3),
        (28, "disconnectx", 3),
        (29, "sigaction", 3),
    ];
    assert_eq!(
        darwin_net_imports(),
        methods
            .iter()
            .map(|&(_, name, _)| name)
            .chain(["__error"])
            .map(|name| NativeImport::function(LIB_SYSTEM, name))
            .collect::<Vec<_>>()
    );
    let fragment = darwin_net_dispatch();
    let code = instructions(&fragment);
    let request = Reg::x(19);
    let x0 = Reg::x(0);
    let xzr = Reg::zr(Width::X);
    assert_eq!(code[0].operands, [reg(SP), reg(SP), add_imm(32)]);
    assert_eq!(code[5].operands, [reg(request), reg(Reg::x(1)), add_imm(0)]);
    assert!(memory(&code[6..7], "str.X.Unsigned", xzr, request, 72));
    assert!(memory(&code[7..8], "str.X.Unsigned", xzr, request, 80));
    assert_eq!(code[8].operands, [reg(xzr), reg(x0), add_imm(19)]);
    assert_eq!(form(&code[10]), "adr");
    let callback = target(&code, 40);
    assert_eq!(
        at(&code, callback).operands,
        [reg(SP), reg(SP), add_imm(16)]
    );

    let calls = &fragment.relocations;
    assert_eq!(calls.len(), methods.len() + 3);
    let errno = calls[methods.len()].offset;
    assert!(memory(
        &code[(errno / 4 + 1) as usize..],
        "ldr.W.Unsigned",
        Reg::w(0),
        x0,
        0
    ));
    assert!(memory(
        &code[(errno / 4 + 2) as usize..],
        "str.X.Unsigned",
        x0,
        request,
        80
    ));
    let success = target(&code, 44);
    assert!(memory(
        &code[(success / 4) as usize..],
        "str.X.Unsigned",
        x0,
        request,
        72
    ));
    assert!(memory(
        &code[(success / 4 + 1) as usize..],
        "ldr.X.Unsigned",
        x0,
        request,
        72
    ));
    for (&(op, name, argc), site) in methods.iter().zip(calls) {
        assert_eq!(site.relocation.kind, RelocKind::Call26);
        assert_eq!(site.relocation.target, format!("__gugu_darwin_c_{name}"));
        let args = site.offset - 4 * argc - if op == 26 { 8 } else { 0 };
        assert_eq!(
            at(&code, args - 8).operands,
            [reg(xzr), reg(x0), add_imm(op)]
        );
        for i in 0..argc {
            let arg = at(&code, args + 4 * i);
            assert_eq!(form(arg), "ldr.X.Unsigned");
            assert_eq!(
                arg.operands,
                [
                    reg(Reg::x(i as u8)),
                    mem(request, AddressMode::Unsigned(i64::from(i) * 8))
                ]
            );
        }
        if op == 26 {
            let n = (site.offset / 4) as usize;
            assert!(memory(
                &code[n - 2..n - 1],
                "ldr.W.Unsigned",
                Reg::w(10),
                request,
                16
            ));
            assert!(memory(&code[n - 1..n], "str.W.Unsigned", Reg::w(10), SP, 0));
        }
        let compare = site.offset
            + if matches!(op, 24 | 25 | 27) {
                4
            } else {
                assert_eq!(form(at(&code, site.offset + 4)), "sbfm.X");
                8
            };
        assert_eq!(form(at(&code, compare)), "adds.X.imm");
        assert_eq!(at(&code, compare).operands, [reg(xzr), reg(x0), add_imm(1)]);
        assert_eq!(at(&code, compare + 4).operands[1], condition(0));
        assert_eq!(target(&code, compare + 4), errno);
        assert_eq!(target(&code, compare + 8), success);
    }
    for (site, (name, offset)) in calls[methods.len()..].iter().zip([
        ("__error", errno),
        ("close", callback + 16),
        ("__error", callback + 24),
    ]) {
        assert_eq!(site.offset, offset);
        assert_eq!(site.relocation.kind, RelocKind::Call26);
        assert_eq!(site.relocation.target, format!("__gugu_darwin_c_{name}"));
    }
    assert_eq!(at(&code, callback + 20).operands[0], reg(Reg::w(0)));
    assert_eq!(target(&code, callback + 20), callback + 32);
    let sigaction = calls[methods.len() - 1].offset;
    let signal_dispatch = target(&code, sigaction - 16);
    assert_eq!(
        at(&code, signal_dispatch).operands,
        [reg(xzr), reg(x0), add_imm(30)]
    );
    let adr = signal_dispatch + 8;
    assert_eq!(form(at(&code, adr)), "adr");
    assert_eq!(at(&code, adr).operands[0], reg(x0));
    assert_eq!(target(&code, adr + 4), success);
    let handler = target(&code, adr);
    assert_eq!(handler, callback + 48);
    assert_eq!(handler as usize + 4, fragment.bytes.len());
    assert_eq!(form(at(&code, handler)), "ret");
    assert_eq!(at(&code, handler).operands, [reg(LR)]);
}

#[test]
fn darwin_resolver_symbol_returns_libsystem_stub_addresses() {
    use crate::{NativeImport, macho::LIB_SYSTEM};

    let names = ["getaddrinfo", "freeaddrinfo"];
    assert_eq!(
        darwin_resolver_imports(),
        names.map(|name| NativeImport::function(LIB_SYSTEM, name))
    );
    let fragment = darwin_resolver_symbol();
    let code = instructions(&fragment);
    let x0 = reg(Reg::x(0));
    assert_eq!(fragment.relocations.len(), 2 * names.len());
    for (op, name) in names.into_iter().enumerate() {
        let start = op as u32 * 20;
        assert_eq!(form(at(&code, start)), "subs.X.imm");
        assert_eq!(
            at(&code, start).operands,
            [reg(Reg::zr(Width::X)), x0.clone(), add_imm(op)]
        );
        assert_eq!(form(at(&code, start + 4)), "b.cond");
        assert_eq!(at(&code, start + 4).operands[1], condition(1));
        assert_eq!(target(&code, start + 4), start + 20);
        assert_eq!(form(at(&code, start + 8)), "adrp");
        assert_eq!(at(&code, start + 8).operands[0], x0);
        assert_eq!(form(at(&code, start + 12)), "add.X.imm");
        assert_eq!(
            at(&code, start + 12).operands,
            [x0.clone(), x0.clone(), add_imm(0)]
        );
        assert_eq!(form(at(&code, start + 16)), "ret");
        assert_eq!(at(&code, start + 16).operands, [reg(LR)]);
        for (i, kind) in [RelocKind::AdrpPage21, RelocKind::AddLo12]
            .into_iter()
            .enumerate()
        {
            let site = &fragment.relocations[2 * op + i];
            assert_eq!(site.offset, start + 8 + i as u32 * 4);
            assert_eq!(site.relocation.kind, kind);
            assert_eq!(site.relocation.target, format!("__gugu_darwin_c_{name}"));
            assert_eq!(site.relocation.addend, 0);
        }
    }
    assert_eq!(code.len(), 11);
    assert_eq!(form(at(&code, 40)), "brk");
}

#[test]
fn darwin_fd_dispatch_uses_native_packet_and_arm64_libsystem_abi() {
    use crate::{NativeImport, macho::LIB_SYSTEM, runtime::foreign_schema::*};

    let names = [
        "read",
        "write",
        "open",
        "close",
        "lseek",
        "stat",
        "lstat",
        "fstat",
        "ftruncate",
        "fsync",
        "fcntl",
        "opendir",
        "readdir",
        "closedir",
        "mkdir",
        "unlink",
        "rmdir",
        "rename",
        "link",
        "symlink",
        "readlink",
        "realpath",
        "getentropy",
        "__error",
    ];
    assert_eq!(
        darwin_fd_imports(),
        names.map(|name| NativeImport::function(LIB_SYSTEM, name)),
    );
    let fragment = darwin_fd_dispatch(true);
    let code = instructions(&fragment);
    let x0 = Reg::x(0);
    let request = Reg::x(19);
    assert_eq!(code[0].operands, [reg(SP), reg(SP), add_imm(32)]);
    assert!(memory(
        &code,
        "ldr.X.Unsigned",
        Reg::x(9),
        request,
        NATIVE_REQUEST_OPERATION
    ));
    assert!(memory(
        &code,
        "str.X.Unsigned",
        x0,
        request,
        NATIVE_REQUEST_VALUE
    ));
    assert!(memory(
        &code,
        "str.X.Unsigned",
        x0,
        request,
        NATIVE_REQUEST_ERROR
    ));
    assert_eq!(fragment.relocations.len(), names.len() + 2);
    // 线程入口先把 op == −1 转交 foreign worker；不发布 DONE 的变体只有文件分派桩。
    let (foreign, relocations) = fragment.relocations.split_first().unwrap();
    assert_eq!(foreign.relocation.kind, RelocKind::Call26);
    assert_eq!(
        foreign.relocation.target,
        crate::x64::mangle::mangle_runtime("foreign_native_worker")
    );
    let file_only = darwin_fd_dispatch(false);
    assert!(
        file_only
            .relocations
            .iter()
            .map(|site| &site.relocation)
            .eq(relocations.iter().map(|site| &site.relocation))
    );
    assert_done_release_acquire(&code, &instructions(&file_only));
    let errno = relocations.last().unwrap().offset;
    assert!(memory(
        &code[(errno / 4) as usize..],
        "ldr.W.Unsigned",
        Reg::w(0),
        x0,
        0
    ));
    let clear_call = &relocations[12];
    assert_eq!(clear_call.relocation.kind, RelocKind::Call26);
    assert_eq!(clear_call.relocation.target, "__gugu_darwin_c___error");
    let clear = at(&code, clear_call.offset + 4);
    assert_eq!(form(clear), "str.W.Unsigned");
    assert_eq!(
        clear.operands,
        [reg(Reg::zr(Width::W)), mem(x0, AddressMode::Unsigned(0))]
    );
    let calls = relocations
        .iter()
        .enumerate()
        .filter_map(|(index, call)| (index != 12).then_some(call));
    for (index, (site, name)) in calls.zip(names).enumerate() {
        assert_eq!(site.relocation.kind, RelocKind::Call26);
        assert_eq!(site.relocation.target, format!("__gugu_darwin_c_{name}"));
        if name == "__error" {
            break;
        }
        let variadic = matches!(name, "open" | "fcntl");
        let fixed = [
            3usize, 3, 2, 1, 3, 2, 2, 2, 2, 1, 2, 1, 1, 1, 2, 1, 1, 2, 2, 2, 3, 2, 2,
        ][index];
        let end = (site.offset / 4) as usize;
        let args_start = end - fixed - if variadic { 2 } else { 0 };
        let args = &code[args_start..end];
        let dispatch = args_start - if name == "readdir" { 4 } else { 2 };
        assert_eq!(form(&code[dispatch]), "subs.X.imm");
        assert_eq!(code[dispatch].operands[2], add_imm(index));
        for i in 0..fixed {
            assert!(memory(
                args,
                "ldr.X.Unsigned",
                Reg::x(i as u8),
                request,
                NATIVE_REQUEST_ARGUMENTS + i * 8
            ));
        }
        if variadic {
            let mode = Reg::w(10);
            assert!(!memory(
                args,
                "ldr.X.Unsigned",
                Reg::x(2),
                request,
                NATIVE_REQUEST_ARGUMENTS + 16
            ));
            assert!(memory(
                args,
                "ldr.W.Unsigned",
                mode,
                request,
                NATIVE_REQUEST_ARGUMENTS + 16
            ));
            assert!(memory(args, "str.W.Unsigned", mode, SP, 0));
        }
        let wide = matches!(name, "read" | "write" | "lseek" | "readlink");
        if matches!(name, "opendir" | "readdir" | "realpath") {
            let readdir = name == "readdir";
            let compare = end + if readdir { 2 } else { 1 };
            assert_eq!(form(&code[compare]), "subs.X.imm");
            assert_eq!(
                code[compare].operands,
                [reg(Reg::zr(Width::X)), reg(x0), add_imm(0)]
            );
            assert_eq!(target(&code, (compare as u32 + 1) * 4), errno);
            let store = if readdir { end + 1 } else { end + 3 };
            assert!(memory(
                &code[store..=store],
                "str.X.Unsigned",
                x0,
                request,
                NATIVE_REQUEST_VALUE
            ));
            continue;
        }
        assert_eq!(
            form(&code[end + 1]),
            if wide { "adds.X.imm" } else { "sbfm.X" }
        );
        assert_eq!(
            target(&code, site.offset + if wide { 8 } else { 12 }),
            errno
        );
    }
}

/// 字节 VM 不区分内存序，只能靠指令结构固定 DONE 的 release/acquire 配对：线程入口
/// stlr 发布、fs_poll ldar 读取。退回普通 str/ldr 时，arm64 弱序下 poller 可能先看到
/// DONE=1，再看到预清零留下的旧 VALUE/ERROR 或旧 packet 结果。
fn assert_done_release_acquire(published: &[Inst], file_only: &[Inst]) {
    use crate::runtime::foreign_schema::NATIVE_REQUEST_THREAD_HANDLE as HANDLE;
    let (request, flag, done, x0) = (Reg::x(19), Reg::x(9), Reg::x(10), Reg::x(0));
    let expect = |inst: &Inst, kind: &str, operands: &[Operand]| {
        assert_eq!((form(inst), &inst.operands[..]), (kind, operands));
    };
    let derive = [reg(done), reg(request), add_imm(HANDLE)];
    let releases = |code: &[Inst]| code.iter().filter(|inst| form(inst) == "stlr.X").count();
    assert_eq!((releases(published), releases(file_only)), (1, 0));
    let stlr = published
        .iter()
        .position(|inst| form(inst) == "stlr.X")
        .unwrap();
    expect(&published[stlr - 2], "movz.X", &[reg(flag), movz(1)]);
    expect(&published[stlr - 1], "add.X.imm", &derive);
    let release = [reg(flag), mem(done, AddressMode::Base)];
    expect(&published[stlr], "stlr.X", &release);
    // 不得以普通 str 写 [x19 + THREAD_HANDLE]；fd_dispatch 变体也不推导完成标志地址。
    let handle = mem(request, AddressMode::Unsigned(HANDLE as i64));
    for code in [published, file_only] {
        assert!(!code.iter().any(|inst| inst.operands.contains(&handle)));
    }
    assert!(!file_only.iter().any(|inst| inst.operands == derive));
    let poll = instructions(&darwin_fs_poll());
    assert_eq!(poll.len(), 3);
    expect(&poll[0], "add.X.imm", &[reg(x0), reg(x0), add_imm(HANDLE)]);
    expect(&poll[1], "ldar.X", &[reg(x0), mem(x0, AddressMode::Base)]);
    expect(&poll[2], "ret", &[reg(LR)]);
}

#[test]
fn context_saves_machine_state_and_restore_entry_joins_the_shared_body() {
    let context = context_switch();
    assert!(context.fragment.relocations.is_empty());
    let code = instructions(&context.fragment);
    let body_offset = target(&code, context.restore_offset + 12);
    let (saved, rest) = code.split_at(body_offset as usize / 4);
    let restored = &rest[..(context.restore_offset - body_offset) as usize / 4];
    for (index, value) in [(0, Reg::x(9)), (1, LR), (10, Reg::x(29))]
        .into_iter()
        .chain((0..8).map(|lane| (2 + usize::from(lane), Reg::x(19 + lane))))
    {
        assert!(memory(saved, "str.X.Unsigned", value, Reg::x(0), index * 8));
        assert!(memory(
            restored,
            "ldr.X.Unsigned",
            value,
            Reg::x(1),
            index * 8
        ));
    }
    for lane in 0..8 {
        let register = Reg::v(8 + lane, Width::D);
        let offset = (11 + usize::from(lane)) * 8;
        assert!(memory(saved, "str.D.Unsigned", register, Reg::x(0), offset));
        assert!(memory(
            restored,
            "ldr.D.Unsigned",
            register,
            Reg::x(1),
            offset
        ));
    }
    assert_eq!(restored[0].operands, [reg(HOT), reg(Reg::x(2)), add_imm(0)]);
    assert_eq!(
        restored[1].operands,
        [reg(PROCESSOR), reg(Reg::x(3)), add_imm(0)]
    );
    assert_eq!(
        restored[restored.len() - 2].operands,
        [reg(SP), reg(Reg::x(9)), add_imm(0)]
    );
    assert_eq!(restored.last().unwrap().operands, [reg(LR)]);
}

#[test]
fn morestack_has_a_stackless_entry_and_reloads_scratch_after_switch() {
    let morestack = morestack_or_poll("switch");
    let code = instructions(&morestack.fragment);
    let [call] = morestack.fragment.relocations.as_slice() else {
        panic!("expected context call")
    };
    assert_eq!(call.relocation.kind, RelocKind::Call26);
    assert_eq!(call.relocation.target, "switch");
    assert_eq!(call.offset + 4, morestack.resume_offset);
    let (saved, restored) = code.split_at(morestack.resume_offset as usize / 4);
    let scratch = Reg::x(13);
    for (register, offset) in [(LR, 0), (Reg::x(10), 8)]
        .into_iter()
        .chain((0..9).map(|lane| (Reg::x(lane), 144 + usize::from(lane) * 8)))
    {
        assert!(memory(saved, "str.X.Unsigned", register, scratch, offset));
        assert!(memory(
            restored,
            "ldr.X.Unsigned",
            register,
            scratch,
            offset
        ));
    }
    for lane in 0..8 {
        let register = Reg::v(lane, Width::Q);
        let offset = 16 + usize::from(lane) * 16;
        assert!(memory(saved, "str.Q.Unsigned", register, scratch, offset));
        assert!(memory(
            restored,
            "ldr.Q.Unsigned",
            register,
            scratch,
            offset
        ));
    }
    assert_eq!(form(&saved[5]), "sub.X.shift");
    assert_eq!(
        saved[5].operands,
        [
            reg(Reg::x(14)),
            reg(Reg::x(14)),
            reg(Reg::x(11)),
            unshifted()
        ]
    );
    assert_eq!(
        saved[6].operands,
        [reg(Reg::x(14)), mem(Reg::x(12), AddressMode::Unsigned(24))]
    );
    assert!(memory(
        saved,
        "ldr.X.Unsigned",
        Reg::x(2),
        PROCESSOR,
        processor::PROCESSOR_SYSTEM_SLOT_OFFSET
    ));
    assert!(
        code.iter()
            .flat_map(|inst| &inst.operands)
            .all(|operand| !matches!(
                operand, Operand::Address(address) if address.base == SP
            ))
    );
}

#[test]
fn poll_retries_the_flag_update_and_tail_calls_preserve_the_link_register() {
    let fragment = safepoint_slow("callback", "collect");
    let code = instructions(&fragment);
    assert_eq!(form(&code[1]), "ldaxr.W");
    assert_eq!(form(&code[4]), "stlxr.W");
    assert_eq!(target(&code, 20), 4);
    assert_eq!(form(at(&code, target(&code, 8))), "clrex");
    let [gc, callback] = fragment.relocations.as_slice() else {
        panic!("expected two tail branches")
    };
    for (relocation, name) in [(gc, "collect"), (callback, "callback")] {
        assert_eq!(relocation.relocation.target, name);
        assert_eq!(relocation.relocation.kind, RelocKind::Branch26);
        assert_eq!(form(at(&code, relocation.offset)), "b");
    }
    assert_eq!(target(&code, 8) + 4, callback.offset);
    assert_eq!(form(at(&code, gc.offset + 4)), "ret");
    assert_eq!(
        at(&code, gc.offset - 4).operands,
        [reg(Reg::x(10)), mem(Reg::x(0), AddressMode::Unsigned(0)),]
    );
    assert!(
        code.iter()
            .flat_map(|inst| &inst.operands)
            .all(|operand| !matches!(
                operand, Operand::Reg(register) if *register == SP
            ))
    );
}

#[test]
fn poll_skips_gc_when_committed_is_at_or_below_the_soft_limit() {
    let fragment = safepoint_slow("callback", "collect");
    let code = instructions(&fragment);
    let gc_offset = fragment.relocations[0].offset;
    let branch_offset = gc_offset - 16;
    let committed = Reg::x(10);
    let limit = Reg::x(11);
    for (offset, register, field) in [(12, committed, 3928), (8, limit, 3952)] {
        let load = at(&code, branch_offset - offset);
        assert_eq!(form(load), "ldr.X.Unsigned");
        assert_eq!(
            load.operands,
            [reg(register), mem(PROCESSOR, AddressMode::Unsigned(field))]
        );
    }
    let compare = at(&code, branch_offset - 4);
    assert_eq!(form(compare), "subs.X.shift");
    assert_eq!(
        compare.operands,
        [
            reg(Reg::zr(Width::X)),
            reg(committed),
            reg(limit),
            unshifted()
        ]
    );
    let branch = at(&code, branch_offset);
    assert_eq!(form(branch), "b.cond");
    assert_eq!(branch.operands[1], condition(9)); // LS: !C || Z
    assert_eq!(target(&code, branch_offset), gc_offset + 4);
    assert_eq!(form(at(&code, gc_offset + 4)), "ret");
}

#[test]
fn rt0_writes_native_boot_fields_and_restores_the_host_registers() {
    let fragment = rt0("start");
    let code = instructions(&fragment);
    let [call] = fragment.relocations.as_slice() else {
        panic!("expected runtime call")
    };
    assert_eq!(call.relocation.kind, RelocKind::Call26);
    assert_eq!(call.relocation.target, "start");
    assert_eq!(&fragment.bytes[..4], &0xd10083ffu32.to_le_bytes());
    let (before, after) = code.split_at(call.offset as usize / 4);
    for (value, field) in [
        (Reg::x(2), offset_of!(Rt0Payload, boot_environment)),
        (Reg::x(3), offset_of!(Rt0Payload, boot_argc)),
        (Reg::x(4), offset_of!(Rt0Payload, boot_argv)),
    ] {
        assert!(memory(before, "str.X.Unsigned", value, Reg::x(9), field));
    }
    for (index, register) in [HOT, PROCESSOR, Reg::x(29), LR].into_iter().enumerate() {
        assert!(memory(before, "str.X.Unsigned", register, SP, index * 8));
        assert!(memory(after, "ldr.X.Unsigned", register, SP, index * 8));
    }
    assert_eq!(
        after[after.len() - 2].operands,
        [reg(SP), reg(SP), add_imm(32)]
    );
    assert_eq!(before[5].operands, [reg(Reg::x(29)), reg(SP), add_imm(16)]);
    assert_eq!(form(after.last().unwrap()), "ret");
}

#[test]
fn rmw_uses_width_specific_exclusives_and_retries_store_failure() {
    for (width, tag) in [(Byte, "B"), (Half, "H"), (Word, "W"), (Doubleword, "X")] {
        for (ordering, load, store) in [
            (Relaxed, "ldxr", "stxr"),
            (Acquire, "ldaxr", "stxr"),
            (Release, "ldxr", "stlxr"),
            (AcqRel, "ldaxr", "stlxr"),
            (SeqCst, "ldaxr", "stlxr"),
        ] {
            for (op, mnemonic) in [
                (Add, "add"),
                (Sub, "sub"),
                (And, "and"),
                (Or, "orr"),
                (Xor, "eor"),
                (Exchange, ""),
            ] {
                let code = instructions(&atomic(op, width, ordering, None).unwrap());
                let store_index = if op == Exchange { 1 } else { 2 };
                assert_eq!(form(&code[0]), format!("{load}.{tag}"));
                assert_eq!(form(&code[store_index]), format!("{store}.{tag}"));
                if op != Exchange {
                    let tag = if width == Doubleword { "X" } else { "W" };
                    assert_eq!(form(&code[1]), format!("{mnemonic}.{tag}.shift"));
                }
                assert_eq!(form(&code[store_index + 1]), "cbnz.W");
                assert_eq!(target(&code, (store_index as u32 + 1) * 4), 0);
                assert_eq!(
                    code[store_index + 2].operands,
                    [reg(Reg::x(0)), reg(Reg::x(4)), add_imm(0)]
                );
            }
        }
    }
}

#[test]
fn cas_mismatch_clears_monitor_and_reports_observed_value_without_a_store() {
    let fragment = atomic(CompareExchange, Byte, AcqRel, Some(Acquire)).unwrap();
    assert!(atomic(CompareExchange, Byte, Release, Some(Acquire)).is_none());
    assert!(atomic(CompareExchange, Byte, AcqRel, Some(Release)).is_none());
    assert!(atomic(CompareExchange, Byte, Acquire, None).is_none());
    let code = instructions(&fragment);
    assert_eq!(code[0].operands.last(), Some(&Operand::Bits(0xff)));
    assert_eq!(form(&code[1]), "ldaxr.B");
    assert_eq!(form(&code[4]), "stlxr.B");
    assert_eq!(target(&code, 20), 4);
    let failure = target(&code, 12);
    assert_eq!(form(at(&code, failure)), "clrex");
    assert_eq!(at(&code, 28).operands, [reg(Reg::w(1)), movz(1)]);
    assert_eq!(
        at(&code, failure + 4).operands,
        [reg(Reg::x(0)), reg(Reg::x(4)), add_imm(0)]
    );
    assert_eq!(at(&code, failure + 8).operands, [reg(Reg::w(1)), movz(0)]);
}

#[test]
fn ordinary_atomics_have_the_expected_machine_encodings() {
    for (width, relaxed, acquire, release) in [
        (Byte, 0x39400000u32, 0x08dffc00u32, 0x089ffc01u32),
        (Half, 0x79400000, 0x48dffc00, 0x489ffc01),
        (Word, 0xb9400000, 0x88dffc00, 0x889ffc01),
        (Doubleword, 0xf9400000, 0xc8dffc00, 0xc89ffc01),
    ] {
        for (op, order, word) in [
            (Load, Relaxed, relaxed),
            (Load, Acquire, acquire),
            (Load, SeqCst, acquire),
            (Store, Relaxed, relaxed - 0x00400000 + 1),
            (Store, Release, release),
            (Store, SeqCst, release),
            (Fence, Acquire, 0xd50339bf),
            (Fence, SeqCst, 0xd5033bbf),
        ] {
            let fragment = atomic(op, width, order, None).unwrap();
            assert_eq!(&fragment.bytes[..4], &word.to_le_bytes());
            assert_eq!(form(instructions(&fragment).last().unwrap()), "ret");
        }
        assert!(atomic(Load, width, Release, None).is_none());
        assert!(atomic(Store, width, Acquire, None).is_none());
        assert!(atomic(Fence, width, Relaxed, None).is_none());
        assert!(atomic(Load, width, Acquire, Some(Relaxed)).is_none());
    }
}
