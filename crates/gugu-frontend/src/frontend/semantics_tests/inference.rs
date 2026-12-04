use super::{accepts, frontend};
use crate::QueryEngine;
use gugu_sema::semantics::comptime::eval::ConstantValue;

#[test]
fn inferred_constants_accept_comptime_blocks_and_lexical_bindings() {
    let source = include_str!("fixtures/const_comptime_blocks.gg");
    let output = frontend(&[("main.gg", source)], &QueryEngine::new())
        .expect("const 块的类型与编译期局部绑定一致");
    let values: Vec<_> = output
        .semantics
        .early_constants
        .constants
        .iter()
        .filter(|entry| entry.key.expr == u32::MAX)
        .map(|entry| entry.value.clone())
        .collect();
    for expected in [
        ConstantValue::Int(3),
        ConstantValue::Int(9),
        ConstantValue::Int(7),
        ConstantValue::Int(120),
        ConstantValue::Bool(true),
        ConstantValue::String("gugu".to_owned()),
        ConstantValue::Tuple(vec![ConstantValue::Int(2), ConstantValue::Bool(true)]),
        ConstantValue::Unit,
    ] {
        assert!(values.contains(&expected), "缺少 {expected:?}：{values:?}");
    }
}

#[test]
fn inferred_comptime_blocks_reject_cycles_and_inconsistent_branches() {
    for source in [
        "const X = comptime { X }\nfn main() {}",
        "const X = comptime { Y }\nconst Y = comptime { X }\nfn main() {}",
        "const X = comptime { if true { 1 } else { false } }\nfn main() {}",
    ] {
        assert!(!accepts(source), "非法常量不应通过：{source}");
    }
}
