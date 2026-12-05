use super::*;
use crate::OptimizationGoal;
use crate::lir::body::CallTarget;

const SOURCE: &str = include_str!("fixtures/optimization.gg");

#[test]
fn optimized_execution_closure_keeps_roots_and_callbacks() {
    for goal in [OptimizationGoal::Speed, OptimizationGoal::Size] {
        let compilation = require_success(
            Compiler::shared().compile_to_lir(request(SOURCE).with_optimization_goal(goal)),
        );
        let lir = compilation.lir.as_ref().unwrap();
        assert!(
            !lir.bodies()
                .iter()
                .any(|body| body.name.ends_with("discarded"))
        );
        assert!(
            lir.bodies()
                .iter()
                .any(|body| body.name.ends_with("callback"))
        );
        assert!(lir.bodies().iter().any(|body| body.name.ends_with("kept")));
        assert!(
            lir.bodies()
                .iter()
                .any(|body| body.name.ends_with("callback_other"))
        );
        let equivalents = lir
            .bodies()
            .iter()
            .filter(|body| body.name.ends_with("same_left") || body.name.ends_with("same_right"))
            .count();
        assert_eq!(
            equivalents,
            if goal == OptimizationGoal::Size { 1 } else { 2 }
        );
        let present: std::collections::BTreeSet<_> =
            lir.bodies().iter().map(|body| body.instance).collect();
        for body in lir.bodies() {
            for instruction in &body.instructions {
                if let Op::Call(call) = &instruction.op
                    && let CallTarget::Instance(key) = call.target
                {
                    assert!(present.contains(&key), "裁剪后所有直接调用必须闭合");
                }
            }
        }
    }
}

#[test]
fn optimization_goal_separates_cache_and_preserves_warm_results() {
    let compiler = Compiler::new();
    let speed = require_success(
        compiler
            .compile_full_for_test(request(SOURCE).with_optimization_goal(OptimizationGoal::Speed)),
    );
    let size = require_success(
        compiler
            .compile_full_for_test(request(SOURCE).with_optimization_goal(OptimizationGoal::Size)),
    );
    let warm = require_success(
        compiler
            .compile_full_for_test(request(SOURCE).with_optimization_goal(OptimizationGoal::Speed)),
    );
    assert_ne!(speed.action_key(), size.action_key());
    assert_ne!(speed.lir_fingerprint(), size.lir_fingerprint());
    assert_eq!(speed.action_key(), warm.action_key());
    assert_eq!(speed.dump_lir(), warm.dump_lir());
}
