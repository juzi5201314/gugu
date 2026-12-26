//! 执行真实文件/资源函数的 LIR；地址是 Vec 下标，外部操作通过显式钩子注入。
mod a64_binding;
mod a64_image;
mod aggregate_traits;
mod allocation_boundaries;
mod array_init;
mod atomic;
mod bench;
mod buffered_io;
mod collections;
mod concurrency;
mod const_generics;
mod constructors;
mod copy;
mod coroutine_locals;
mod custom_harness;
mod debug_builders;
#[path = "dependency_tests.rs"]
mod dependency_tests;
mod derive;
mod derive_constraints;
mod docs_examples;
mod duration;
mod dyn_erasure;
mod enum_discriminants;
mod file_buffer;
mod float_arithmetic;
mod float_formatting;
mod for_continue;
mod formatting;
mod harness;
mod hashing;
mod managed_statics;
mod math;
mod math_fma;
mod math_special;
mod math_transcendental;
mod math_trig;
mod memory;
mod network;
mod normalization;
mod opaque_returns;
mod operator_methods;
mod panic;
mod path;
mod platform;
mod printing;
mod process;
mod random;
mod resource;
mod root_trace;
mod runtime_entry;
mod scoped_views;
mod secure_hashing;
mod select_cleanup;
mod sequence_collections;
mod signal;
mod slice_patterns;
mod source_locations;
mod static_fields;
mod strings;
mod system_time_shift;
mod test_runner;
mod trace;
mod try_expression;
mod type_names;
mod unicode;
mod wide_division;
mod wide_negation;

use crate::lir::body::{
    AtomicOp, Body, Condition, Conversion, FloatOp, IntOp, Op, Terminator, Type, range,
};
use crate::{Compilation, CompileRequest, Compiler, TargetName};
use std::cmp::Ordering;
use std::collections::HashSet;

fn named<'a>(output: &'a Compilation, name: &str) -> &'a Body {
    let module = output.hir.as_ref().unwrap().module();
    let mut definitions = module
        .definitions
        .iter()
        .filter(|definition| definition.name == name)
        .map(|definition| definition.key);
    let first = definitions.next().expect("真实标准库函数");
    let mut bodies = output.lir.as_ref().unwrap().bodies().iter();
    if let Some(second) = definitions.next() {
        // 名称可跨模块重复：收集匹配 key 后，按原 LIR body 顺序选第一个。
        let mut keys = HashSet::from([first, second]);
        keys.extend(definitions);
        bodies
            .find(|body| keys.contains(&body.owner))
            .expect("真实标准库函数")
    } else {
        bodies
            .find(|body| body.owner == first)
            .expect("真实标准库函数")
    }
}

fn runtime_body<'a>(output: &'a Compilation, module: &str, name: &str) -> &'a Body {
    let hir = output.hir.as_ref().unwrap().module();
    let path = format!("std/runtime/{module}.gg");
    let key = hir
        .definitions
        .iter()
        .find(|definition| {
            definition.name == name
                && definition
                    .location
                    .as_ref()
                    .is_some_and(|location| hir.sources[location.source as usize].path == path)
        })
        .expect("运行时定义")
        .key;
    output
        .lir
        .as_ref()
        .unwrap()
        .bodies()
        .iter()
        .find(|body| body.owner == key)
        .expect("运行时 LIR")
}

#[test]
fn native_file_errors_preserve_categories_and_unknown_codes() {
    for (target, cases) in [
        (
            TargetName::X86_64Linux,
            &[
                (1, 1),
                (13, 1),
                (18, 21),
                (17, 2),
                (30, 27),
                (28, 26),
                (9, 10),
                (20, 18),
                (21, 19),
                (39, 20),
            ][..],
        ),
        (
            TargetName::X86_64Windows,
            &[
                (5, 1),
                (32, 1),
                (33, 1),
                (1314, 1),
                (17, 21),
                (80, 2),
                (183, 2),
                (19, 27),
                (112, 26),
                (6, 10),
                (267, 18),
                (145, 20),
            ][..],
        ),
    ] {
        let output = Compiler::shared().compile_to_lir(CompileRequest::single_file(
            "main.gg",
            "use std.io as io\nfn main() { _ = io.from_native_error(13) }",
            target,
        ));
        assert!(output.is_success(), "{:?}", output.diagnostics().items());
        let body = named(&output, "from_native_error");
        for &(code, tag) in cases.iter().chain(&[(u64::MAX, 9), (123456, 30)]) {
            let memory = execute(body, &[0, code]);
            assert_eq!(memory[0], tag, "{target:?} code={code}");
            if tag == 30 {
                assert_eq!(u64::from_le_bytes(memory[8..16].try_into().unwrap()), code);
                assert_eq!(memory[16], 1, "未知错误没有伪造来源链");
            }
        }
    }
}

#[test]
fn file_options_validate_every_combination_before_native_open() {
    let output = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg", "use std.fs as fs\nuse std.path.{Path}\nfn main() { _ = fs.open(Path::from_string(\"unused\"), fs.OpenOptions::new()) }", TargetName::X86_64Linux,
    ));
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    let body = named(&output, "flags");
    for bits in 0..128u64 {
        let packed = (0..7).fold(0, |packed, field| {
            packed | ((bits >> field & 1) << (field * 8))
        });
        let memory = execute(body, &[0, packed]);
        let read = bits & 1 != 0;
        let write = bits & 2 != 0;
        let append = bits & 4 != 0;
        let truncate = bits & 8 != 0;
        let valid = (read || write || append)
            && (bits & 56 == 0 || write || append)
            && !(truncate && append);
        assert_eq!(memory[0] == 0, valid, "options={bits:07b}");
        if valid {
            let expected = if bits & 32 != 0 { bits & !8 } else { bits };
            assert_eq!(
                u64::from_le_bytes(memory[8..16].try_into().unwrap()),
                expected
            );
        } else {
            assert_eq!(memory[8], 3, "非法组合必须返回 InvalidInput");
        }
    }
}

#[test]
fn windows_nofollow_defers_truncation_until_handle_validation() {
    let output = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg", "use std.fs as fs\nuse std.path.{Path}\nfn main() { _ = fs.open(Path::from_string(\"unused\"), fs.OpenOptions::new()) }", TargetName::X86_64Windows,
    ));
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    let body = named(&output, "open_creation");
    for bits in 0..128u64 {
        let memory = execute(body, &[bits]);
        let disposition = u64::from_le_bytes(memory[..8].try_into().unwrap());
        if bits & 32 != 0 {
            assert_eq!(disposition, 1, "create_new 必须排他创建");
        } else if bits & 64 == 0 {
            assert_eq!(
                disposition,
                if bits & 16 != 0 { 4 } else { 3 },
                "nofollow 不能使用 CREATE_ALWAYS/TRUNCATE_EXISTING"
            );
        } else {
            let expected = match (bits & 16 != 0, bits & 8 != 0) {
                (true, true) => 2,
                (true, false) => 4,
                (false, true) => 5,
                (false, false) => 3,
            };
            assert_eq!(disposition, expected);
        }
    }
}

/// 仅支持这些固定纯函数的操作集；额外调用或未登记操作直接失败。
fn execute(body: &Body, arguments: &[u64]) -> Vec<u8> {
    let mut memory = vec![0; 128];
    let returned = interpret(body, arguments, &mut memory, &mut |target, _, _| {
        panic!("纯函数不应调用外部目标：{target:?}")
    });
    for (index, value) in returned.into_iter().enumerate() {
        memory[index * 8..index * 8 + 8].copy_from_slice(&value.to_le_bytes());
    }
    memory
}

#[derive(Debug)]
enum Boundary<'a> {
    Call(&'a crate::lir::body::CallTarget),
    Indirect {
        code: usize,
    },
    Vtable {
        slot: u32,
        dispatch: crate::backend::x64::abi::Dispatch,
    },
    Machine(crate::runtime::RuntimeMachineOp),
    Platform(crate::runtime::platform_schema::PlatformOp),
    Storage(&'a Op),
}

fn call_boundary(call: &crate::lir::body::Call) -> Boundary<'_> {
    if call.target == crate::lir::body::CallTarget::Indirect {
        let code = call
            .parameters
            .iter()
            .position(|parameter| parameter.provenance == Some(crate::lir::body::Provenance::Code))
            .expect("间接调用具有代码车道");
        Boundary::Indirect { code }
    } else if let crate::lir::body::CallTarget::Vtable { slot } = call.target {
        let layout = crate::backend::x64::abi::classify_call(call, TargetName::X86_64Linux)
            .expect("动态调用具有有效 ABI");
        Boundary::Vtable {
            slot,
            dispatch: layout.dispatch.expect("动态调用具有派发位置"),
        }
    } else {
        Boundary::Call(&call.target)
    }
}

type CallHook<'a> = dyn FnMut(Boundary<'_>, &[u64], &mut Vec<u8>) -> Vec<u64> + 'a;

fn interpret(
    body: &Body,
    arguments: &[u64],
    memory: &mut Vec<u8>,
    call: &mut CallHook<'_>,
) -> Vec<u64> {
    interpret_bounded(body, arguments, memory, call, 256)
}

/// 纯标量 fixture 使用同一进程内解释器，且不得跨调用或外部存储边界。
pub(super) fn interpret_scalar_fixture(body: &Body, arguments: &[u64]) -> Vec<u64> {
    interpret(body, arguments, &mut Vec::new(), &mut |boundary, _, _| {
        panic!("纯标量 fixture 不应跨外部边界：{boundary:?}")
    })
}

fn interpret_bounded(
    body: &Body,
    arguments: &[u64],
    memory: &mut Vec<u8>,
    call: &mut CallHook<'_>,
    block_budget: usize,
) -> Vec<u64> {
    interpret_traced(body, arguments, memory, call, block_budget, None)
}

fn word_at(memory: &[u8], at: u64) -> u64 {
    u64::from_le_bytes(memory[at as usize..at as usize + 8].try_into().unwrap())
}

fn integer_to_float(value: u64, from: Type, to: Type, signed: bool) -> u64 {
    let signed_value = signed_scalar(value, from);
    match (to, signed) {
        (Type::F32, true) => u64::from((signed_value as f32).to_bits()),
        (Type::F32, false) => u64::from((value as f32).to_bits()),
        (Type::F64, true) => (signed_value as f64).to_bits(),
        (Type::F64, false) => (value as f64).to_bits(),
        _ => panic!("非浮点转换目标：{to:?}"),
    }
}

fn signed_scalar(value: u64, ty: Type) -> i64 {
    let bits = ty.bytes().unwrap() * 8;
    ((value << (64 - bits)) as i64) >> (64 - bits)
}

fn float_operation(operation: FloatOp, ty: Type, args: &[u64]) -> u64 {
    macro_rules! calculate {
        ($float:ty, $bits:ty) => {{
            let left = <$float>::from_bits(args[0] as $bits);
            let right = args
                .get(1)
                .map_or(0.0, |bits| <$float>::from_bits(*bits as $bits));
            match operation {
                FloatOp::Add => left + right,
                FloatOp::Sub => left - right,
                FloatOp::Mul => left * right,
                FloatOp::Div => left / right,
                FloatOp::Neg => -left,
            }
            .to_bits() as u64
        }};
    }
    match ty {
        Type::F32 => calculate!(f32, u32),
        Type::F64 => calculate!(f64, u64),
        _ => panic!("非浮点运算类型：{ty:?}"),
    }
}

fn interpret_traced(
    body: &Body,
    arguments: &[u64],
    memory: &mut Vec<u8>,
    call: &mut CallHook<'_>,
    block_budget: usize,
    frames: Option<root_trace::Frames>,
) -> Vec<u64> {
    let frame_base = memory.len();
    let mut trace = frames.map(|frames| root_trace::RootTrace::new(body, frames));
    let mut pending_panic = None;
    let slots: Vec<_> = body
        .stack_slots
        .iter()
        .map(|slot| {
            let base = memory.len() as u64;
            memory.resize(memory.len() + slot.bytes as usize, 0);
            base
        })
        .collect();
    let mut root_bases = vec![None; body.stack_slots.len()];
    if !body.stack_slots.is_empty() {
        for instruction in &body.instructions {
            if let Op::RootInitAddr(id) = instruction.op
                && root_bases[id.index()].is_none()
            {
                let base = memory.len() as u64;
                memory.resize(memory.len() + body.stack_slots[id.index()].roots.len(), 0);
                root_bases[id.index()] = Some(base);
            }
        }
    }
    let mut values = vec![0u64; body.values.len()];
    let mut args = Vec::new();
    let mut incoming = Vec::new();
    let mut block = body.entry;
    assert_eq!(body.params(block).len() - 1, arguments.len());
    for (parameter, value) in body.params(block).iter().skip(1).zip(arguments) {
        values[parameter.value.index()] = *value;
    }
    for _ in 0..block_budget {
        for (position, instruction) in body.instructions
            [range(&body.blocks[block.index()].instructions)]
        .iter()
        .enumerate()
        {
            if let Some(trace) = &mut trace {
                trace.at(
                    block,
                    position as u32,
                    &mut root_trace::Context {
                        body,
                        slots: &slots,
                        values: &values,
                        memory,
                        root_bases: &root_bases,
                    },
                );
            }
            let operands = body.args(&instruction.arguments);
            args.clear();
            args.extend(operands.iter().map(|value| values[value.index()]));
            let value = match instruction.op {
                Op::StackCheck
                | Op::ScopedViewBegin { .. }
                | Op::ScopedViewEnd { .. }
                | Op::SafepointPoll { .. }
                | Op::RegionPublish { .. }
                | Op::RegionReset { .. }
                | Op::PromoteManaged { .. }
                | Op::RegionTransfer { .. } => continue,
                Op::Call(ref invoked) => {
                    let returned = call(call_boundary(invoked), &args, memory);
                    assert_eq!(returned.len(), instruction.results.len());
                    values[range(&instruction.results)].copy_from_slice(&returned);
                    continue;
                }
                Op::RuntimeMachineCall(operation) => {
                    let returned = call(Boundary::Machine(operation), &args, memory);
                    assert_eq!(returned.len(), instruction.results.len());
                    values[range(&instruction.results)].copy_from_slice(&returned);
                    continue;
                }
                Op::PlatformCall(operation) => {
                    let returned = call(Boundary::Platform(operation), &args, memory);
                    assert_eq!(returned.len(), instruction.results.len());
                    values[range(&instruction.results)].copy_from_slice(&returned);
                    continue;
                }
                ref operation @ (Op::GcAlloc { .. }
                | Op::RegionAlloc { .. }
                | Op::SymbolAddr(_)
                | Op::GcWriteBarrier { .. }) => {
                    let returned = call(Boundary::Storage(operation), &args, memory);
                    assert_eq!(returned.len(), instruction.results.len());
                    values[range(&instruction.results)].copy_from_slice(&returned);
                    continue;
                }
                Op::IConst(value) | Op::FConst(value) => value,
                Op::Integer(IntOp::MulWide) => {
                    let product = u128::from(args[0]) * u128::from(args[1]);
                    values[range(&instruction.results)]
                        .copy_from_slice(&[product as u64, (product >> 64) as u64]);
                    continue;
                }
                Op::Integer(op @ (IntOp::AddCarry | IntOp::SubBorrow)) => {
                    let (value, first) = if op == IntOp::AddCarry {
                        args[0].overflowing_add(args[1])
                    } else {
                        args[0].overflowing_sub(args[1])
                    };
                    let (value, second) = if op == IntOp::AddCarry {
                        value.overflowing_add(args[2])
                    } else {
                        value.overflowing_sub(args[2])
                    };
                    values[range(&instruction.results)]
                        .copy_from_slice(&[value, u64::from(first || second)]);
                    continue;
                }
                Op::StackAddr(slot) => slots[slot.index()],
                Op::RootInitAddr(slot) => root_bases[slot.index()].unwrap(),
                Op::PtrOffset => args[0].wrapping_add(args[1]),
                Op::Convert(crate::lir::body::Conversion::SignExtend) => {
                    let bits = body.values[operands[0].index()].kind.ty.bytes().unwrap() * 8;
                    ((args[0] << (64 - bits)) as i64 >> (64 - bits)) as u64
                }
                Op::Convert(Conversion::IntToFloat { signed }) => {
                    let from = body.values[operands[0].index()].kind.ty;
                    let to = body.values[instruction.results.start as usize].kind.ty;
                    integer_to_float(args[0], from, to, signed)
                }
                Op::Convert(Conversion::FloatToInt { signed }) => {
                    let from = body.values[operands[0].index()].kind.ty;
                    let value = match from {
                        Type::F32 => f64::from(f32::from_bits(args[0] as u32)),
                        Type::F64 => f64::from_bits(args[0]),
                        _ => panic!("非浮点转换来源：{from:?}"),
                    };
                    if signed {
                        (value as i64) as u64
                    } else {
                        value as u64
                    }
                }
                Op::Convert(Conversion::FloatResize) => {
                    match body.values[operands[0].index()].kind.ty {
                        Type::F32 => f64::from(f32::from_bits(args[0] as u32)).to_bits(),
                        Type::F64 => u64::from((f64::from_bits(args[0]) as f32).to_bits()),
                        from => panic!("非浮点转换来源：{from:?}"),
                    }
                }
                Op::Convert(
                    crate::lir::body::Conversion::Truncate
                    | crate::lir::body::Conversion::ZeroExtend
                    | crate::lir::body::Conversion::PointerCast
                    | crate::lir::body::Conversion::PointerToInt
                    | crate::lir::body::Conversion::IntToPointer
                    | crate::lir::body::Conversion::RawToReference,
                ) => args[0],
                Op::Convert(Conversion::Bitcast) => args[0],
                Op::Float(operation) => {
                    let ty = body.values[instruction.results.start as usize].kind.ty;
                    float_operation(operation, ty, &args)
                }
                Op::Integer(op) => match op {
                    IntOp::Add => args[0].wrapping_add(args[1]),
                    IntOp::Sub => args[0].wrapping_sub(args[1]),
                    IntOp::Not => !args[0],
                    IntOp::Neg => args[0].wrapping_neg(),
                    IntOp::Xor => args[0] ^ args[1],
                    IntOp::RemUnsigned => args[0] % args[1],
                    IntOp::DivUnsigned => args[0] / args[1],
                    IntOp::RemSigned | IntOp::DivSigned => {
                        let ty = body.values[operands[0].index()].kind.ty;
                        let left = signed_scalar(args[0], ty);
                        let right = signed_scalar(args[1], ty);
                        let value = if op == IntOp::RemSigned {
                            left.wrapping_rem(right)
                        } else {
                            left.wrapping_div(right)
                        };
                        u64::from_ne_bytes(value.to_ne_bytes())
                    }
                    IntOp::Mul => args[0].wrapping_mul(args[1]),
                    IntOp::And => args[0] & args[1],
                    IntOp::Or => args[0] | args[1],
                    IntOp::Shl | IntOp::ShrUnsigned | IntOp::ShrSigned => {
                        let ty = body.values[operands[0].index()].kind.ty;
                        let amount = args[1] % (ty.bytes().unwrap() * 8);
                        if op == IntOp::Shl {
                            args[0] << amount
                        } else if op == IntOp::ShrUnsigned {
                            args[0] >> amount
                        } else {
                            (signed_scalar(args[0], ty) >> amount) as u64
                        }
                    }
                    _ => panic!("未登记整数操作：{op:?}"),
                },
                Op::Compare { condition, signed } => {
                    let ordering = match body.values[operands[0].index()].kind.ty {
                        Type::F32 => f32::from_bits(args[0] as u32)
                            .partial_cmp(&f32::from_bits(args[1] as u32)),
                        Type::F64 => f64::from_bits(args[0]).partial_cmp(&f64::from_bits(args[1])),
                        ty if signed => {
                            Some(signed_scalar(args[0], ty).cmp(&signed_scalar(args[1], ty)))
                        }
                        _ => Some(args[0].cmp(&args[1])),
                    };
                    u64::from(match condition {
                        Condition::Eq => ordering == Some(Ordering::Equal),
                        Condition::Ne => ordering != Some(Ordering::Equal),
                        Condition::Lt => ordering == Some(Ordering::Less),
                        Condition::Le => matches!(ordering, Some(Ordering::Less | Ordering::Equal)),
                        Condition::Gt => ordering == Some(Ordering::Greater),
                        Condition::Ge => {
                            matches!(ordering, Some(Ordering::Greater | Ordering::Equal))
                        }
                    })
                }
                Op::Store(_)
                | Op::Atomic {
                    op: AtomicOp::Store,
                    ..
                } => {
                    let bytes = body.values[operands[1].index()].kind.ty.bytes().unwrap() as usize;
                    let at = args[0] as usize;
                    memory[at..at + bytes].copy_from_slice(&args[1].to_le_bytes()[..bytes]);
                    continue;
                }
                Op::Load(_)
                | Op::Atomic {
                    op: AtomicOp::Load, ..
                } => {
                    let bytes = body.values[instruction.results.start as usize]
                        .kind
                        .ty
                        .bytes()
                        .unwrap() as usize;
                    let at = args[0] as usize;
                    let mut word = [0; 8];
                    word[..bytes].copy_from_slice(&memory[at..at + bytes]);
                    u64::from_le_bytes(word)
                }
                Op::Atomic {
                    op:
                        op @ (AtomicOp::Or
                        | AtomicOp::And
                        | AtomicOp::Exchange
                        | AtomicOp::CompareExchange),
                    ..
                } => {
                    let bytes = body.values[instruction.results.start as usize]
                        .kind
                        .ty
                        .bytes()
                        .unwrap() as usize;
                    let at = args[0] as usize;
                    let mut word = [0; 8];
                    word[..bytes].copy_from_slice(&memory[at..at + bytes]);
                    let old = u64::from_le_bytes(word);
                    let new = match op {
                        AtomicOp::Or => old | args[1],
                        AtomicOp::And => old & args[1],
                        AtomicOp::Exchange => args[1],
                        AtomicOp::CompareExchange => {
                            let equal = old == args[1];
                            values[instruction.results.start as usize + 1] = u64::from(equal);
                            if equal { args[2] } else { old }
                        }
                        _ => unreachable!(),
                    };
                    memory[at..at + bytes].copy_from_slice(&new.to_le_bytes()[..bytes]);
                    old
                }
                // 解释器按单线程顺序推进；fence 没有额外值结果或内存写入。
                Op::Atomic {
                    op: AtomicOp::Fence,
                    ..
                } => continue,
                Op::Memmove { bytes } | Op::Memcpy { bytes } => {
                    memory.copy_within(
                        args[1] as usize..args[1] as usize + bytes as usize,
                        args[0] as usize,
                    );
                    continue;
                }
                Op::Select => {
                    if args[0] != 0 {
                        args[1]
                    } else {
                        args[2]
                    }
                }
                Op::Memset { bytes } => {
                    memory[args[0] as usize..args[0] as usize + bytes as usize].fill(args[1] as u8);
                    continue;
                }
                ref op => panic!("纯函数解释器遇到未登记操作：{op:?}"),
            };
            let ty = body.values[instruction.results.start as usize].kind.ty;
            let bits = ty.bytes().unwrap() * 8;
            values[instruction.results.start as usize] = if bits < 64 {
                value & ((1 << bits) - 1)
            } else {
                value
            };
        }
        if let Some(trace) = &mut trace {
            trace.at(
                block,
                body.blocks[block.index()].instructions.len() as u32,
                &mut root_trace::Context {
                    body,
                    slots: &slots,
                    values: &values,
                    memory,
                    root_bases: &root_bases,
                },
            );
        }
        let edge = match &body.blocks[block.index()].terminator {
            Terminator::Invoke {
                call: invoked,
                arguments,
                results,
                normal,
                unwind,
                ..
            } => {
                args.clear();
                args.extend(
                    body.args(arguments)
                        .iter()
                        .map(|value| values[value.index()]),
                );
                let saved = memory.len();
                let returned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    call(call_boundary(invoked), &args, memory)
                }));
                match returned {
                    Ok(returned) => {
                        assert_eq!(returned.len(), results.len());
                        values[range(results)].copy_from_slice(&returned);
                        *normal
                    }
                    Err(panic) if panic.is::<root_trace::InterpretedPanic>() => {
                        memory.truncate(saved);
                        pending_panic = Some(panic);
                        *unwind
                    }
                    Err(panic) => std::panic::resume_unwind(panic),
                }
            }
            Terminator::Jump(edge) => *edge,
            Terminator::Branch { condition, yes, no } => {
                if values[condition.index()] != 0 {
                    *yes
                } else {
                    *no
                }
            }
            Terminator::Switch {
                value,
                cases,
                otherwise,
            } => body.switch_cases[range(cases)]
                .iter()
                .find(|(case, _)| *case == values[value.index()])
                .map_or(*otherwise, |(_, edge)| *edge),
            Terminator::Return {
                values: returned, ..
            } => {
                let returned = body
                    .args(returned)
                    .iter()
                    .map(|value| values[value.index()])
                    .collect();
                memory.truncate(frame_base);
                return returned;
            }
            Terminator::ResumePanic { .. } => {
                memory.truncate(frame_base);
                std::panic::resume_unwind(pending_panic.expect("panic 沿真实 unwind 边传播"));
            }
            other => panic!("纯函数解释器遇到未登记终结符：{}: {other:?}", body.name),
        };
        let edge = &body.edges[edge.index()];
        incoming.clear();
        incoming.extend(
            body.args(&edge.arguments)
                .iter()
                .map(|value| values[value.index()]),
        );
        for (parameter, &value) in body.params(edge.to).iter().zip(&incoming) {
            values[parameter.value.index()] = value;
        }
        block = edge.to;
    }
    panic!(
        "固定函数 {:?} 未在 {block_budget} 个基本块预算内终止：块 {:?} 参数 {:?}",
        body.instance,
        block,
        body.params(block)
            .iter()
            .map(|p| values[p.value.index()])
            .collect::<Vec<_>>()
    )
}
