//! LIR 固定优化管线：pass 顺序、共享图算法与唯一重写入口。
//!
//! 顺序在编译期固定；驱动每跑一个 pass 立即重建 arena 并运行结构 verifier。
pub mod abi;
pub mod barriers;
pub mod cfg;
pub mod constants;
pub mod dce;
pub mod graph;
pub mod gvn;
pub mod gvn_key;
pub mod licm;
pub mod loops;
pub mod policy;
pub mod poll;
pub mod rewrite;
pub mod sharing;
pub mod strength;
pub mod unwind;
pub mod vectorize;
pub mod versioning;

use super::body::Body;
use super::invalid;
use crate::hir;
use crate::target::TargetOracle;
use crate::{BackendCostProfile, Diagnostic, DiagnosticCode};
use rewrite::Editor;

/// 固定 LIR pass；枚举顺序即执行顺序。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LirPass {
    VerifySsaAndMemory,
    CanonicalizeCfg,
    SparseConditionalConstants,
    AlgebraicSimplification,
    GlobalValueNumbering,
    DeadStoreAndDeadValueElimination,
    ShareTerminalBlocks,
    CanonicalizeLoops,
    LoopInvariantCodeMotion,
    StrengthReduction,
    LoopVersioningAndUnswitching,
    LoopVectorizationAndUnrolling,
    LowerAllocationAndBarrierFastPaths,
    LowerTargetAbi,
    LegalizeX86_64,
    LowerUnwindEdges,
    ClassifyPollFreeLeafAndPlaceBudgetedPolls,
    LowerPollFastPaths,
    PrepareRegisterAllocation,
}

/// 固定管线顺序；禁止运行时重排。
pub const LIR_PASS_ORDER: &[LirPass] = &[
    LirPass::VerifySsaAndMemory,
    LirPass::CanonicalizeCfg,
    LirPass::SparseConditionalConstants,
    LirPass::AlgebraicSimplification,
    LirPass::GlobalValueNumbering,
    LirPass::DeadStoreAndDeadValueElimination,
    LirPass::ShareTerminalBlocks,
    LirPass::CanonicalizeLoops,
    LirPass::LoopInvariantCodeMotion,
    LirPass::StrengthReduction,
    LirPass::LoopVersioningAndUnswitching,
    LirPass::LoopVectorizationAndUnrolling,
    LirPass::LowerAllocationAndBarrierFastPaths,
    LirPass::LowerTargetAbi,
    LirPass::LegalizeX86_64,
    LirPass::LowerUnwindEdges,
    LirPass::ClassifyPollFreeLeafAndPlaceBudgetedPolls,
    LirPass::LowerPollFastPaths,
    LirPass::PrepareRegisterAllocation,
];

impl LirPass {
    pub fn name(self) -> &'static str {
        match self {
            Self::VerifySsaAndMemory => "VerifySsaAndMemory",
            Self::CanonicalizeCfg => "CanonicalizeCfg",
            Self::SparseConditionalConstants => "SparseConditionalConstants",
            Self::AlgebraicSimplification => "AlgebraicSimplification",
            Self::GlobalValueNumbering => "GlobalValueNumbering",
            Self::DeadStoreAndDeadValueElimination => "DeadStoreAndDeadValueElimination",
            Self::ShareTerminalBlocks => "ShareTerminalBlocks",
            Self::CanonicalizeLoops => "CanonicalizeLoops",
            Self::LoopInvariantCodeMotion => "LoopInvariantCodeMotion",
            Self::StrengthReduction => "StrengthReduction",
            Self::LoopVersioningAndUnswitching => "LoopVersioningAndUnswitching",
            Self::LoopVectorizationAndUnrolling => "LoopVectorizationAndUnrolling",
            Self::LowerAllocationAndBarrierFastPaths => "LowerAllocationAndBarrierFastPaths",
            Self::LowerTargetAbi => "LowerTargetAbi",
            Self::LegalizeX86_64 => "LegalizeX86_64",
            Self::LowerUnwindEdges => "LowerUnwindEdges",
            Self::ClassifyPollFreeLeafAndPlaceBudgetedPolls => {
                "ClassifyPollFreeLeafAndPlaceBudgetedPolls"
            }
            Self::LowerPollFastPaths => "LowerPollFastPaths",
            Self::PrepareRegisterAllocation => "PrepareRegisterAllocation",
        }
    }
}

/// 单函数 pass 的派发；poll 两个 pass 在 world 级运行，不在此处出现。
fn run_pass(
    pass: LirPass,
    editor: &mut Editor,
    profile: &BackendCostProfile,
    target: &dyn TargetOracle,
) -> Result<bool, Diagnostic> {
    match pass {
        LirPass::VerifySsaAndMemory | LirPass::PrepareRegisterAllocation => {
            Err(invalid("结构验证阶段不进入改写编辑器"))
        }
        LirPass::CanonicalizeCfg => cfg::canonicalize(editor),
        LirPass::SparseConditionalConstants => constants::sparse_conditional(editor),
        LirPass::AlgebraicSimplification => constants::algebraic_simplify(editor),
        LirPass::GlobalValueNumbering => gvn::run(editor),
        LirPass::DeadStoreAndDeadValueElimination => dce::run(editor),
        LirPass::ShareTerminalBlocks => sharing::tails(editor),
        LirPass::CanonicalizeLoops => loops::canonicalize(editor),
        LirPass::LoopInvariantCodeMotion => licm::run(editor),
        LirPass::StrengthReduction => strength::run(editor),
        LirPass::LoopVersioningAndUnswitching => versioning::run(editor),
        LirPass::LoopVectorizationAndUnrolling => vectorize::run(editor, profile),
        LirPass::LowerAllocationAndBarrierFastPaths => barriers::run(editor),
        LirPass::LowerTargetAbi => abi::lower_target_abi(editor),
        LirPass::LegalizeX86_64 => abi::legalize_x86_64(editor, target),
        LirPass::LowerUnwindEdges => Ok(unwind::run(editor)),
        LirPass::ClassifyPollFreeLeafAndPlaceBudgetedPolls | LirPass::LowerPollFastPaths => {
            Err(invalid("poll pass 必须在 world 级运行"))
        }
    }
}

/// 对全部函数体运行固定管线；每个 pass 后立即运行结构 verifier。
///
/// `installed[i]` 为真的 body 来自内建函数表，已是 poll 之后的形态：跳过逐 body pass，只
/// 进入 world 级 poll 播种，最终 verifier 由调用方统一运行。
pub fn optimize_world(
    bodies: &mut Vec<Body>,
    installed: &[bool],
    module: &hir::Module,
    profile: &BackendCostProfile,
    target: &dyn TargetOracle,
    goal: gugu_base::OptimizationGoal,
) -> Result<(), Vec<Diagnostic>> {
    let mut optimized = Vec::with_capacity(bodies.len());
    for (body, installed) in bodies.drain(..).zip(installed) {
        if *installed {
            optimized.push(body);
            continue;
        }
        super::verify::verify_structure(&body, module)
            .map_err(|error| vec![pack(LirPass::VerifySsaAndMemory.name(), error)])?;
        let mut editor = Editor::new(body);
        for pass in LIR_PASS_ORDER {
            if *pass == LirPass::ShareTerminalBlocks && goal != gugu_base::OptimizationGoal::Size {
                continue;
            }
            // 版本化和展开会复制循环体；size 保留标量优化及相同的安全点语义。
            if goal == gugu_base::OptimizationGoal::Size
                && matches!(
                    pass,
                    LirPass::LoopVersioningAndUnswitching | LirPass::LoopVectorizationAndUnrolling
                )
            {
                continue;
            }
            if matches!(
                pass,
                LirPass::VerifySsaAndMemory | LirPass::PrepareRegisterAllocation
            ) {
                continue;
            }
            if matches!(
                pass,
                LirPass::ClassifyPollFreeLeafAndPlaceBudgetedPolls | LirPass::LowerPollFastPaths
            ) {
                continue;
            }
            // no-op pass 沿用工作图；只有变化时才物化并重新验证。
            let changed = run_pass(*pass, &mut editor, profile, target)
                .map_err(|error| vec![pack(pass.name(), error)])?;
            if changed {
                let current = editor
                    .finish()
                    .map_err(|error| vec![pack(pass.name(), error)])?;
                super::verify::verify_structure(&current, module)
                    .map_err(|error| vec![pack(pass.name(), error)])?;
                editor = Editor::new(current);
            }
        }
        let current = editor.unchanged();
        super::verify::verify_structure(&current, module)
            .map_err(|error| vec![pack(LirPass::PrepareRegisterAllocation.name(), error)])?;
        optimized.push(current);
    }
    *bodies = optimized;
    poll::run_world(bodies, installed, module, target).map_err(|error| vec![error])?;
    Ok(())
}

fn pack(pass: &str, error: Diagnostic) -> Diagnostic {
    Diagnostic::error(
        DiagnosticCode::LirInvariant,
        format!("LIR pass {pass} 之后不变量被破坏：{}", error.message()),
        None,
    )
}
