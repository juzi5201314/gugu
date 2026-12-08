use crate::semantics::{
    CheckedSemantics, Model, comptime::EarlyConstTable, model::PlatformIntrinsic,
};
use crate::{Diagnostic, DiagnosticCode};

fn check(source: &str) -> Result<CheckedSemantics, Vec<Diagnostic>> {
    let sources = crate::SourceMap::new(vec![
        crate::source::SourceSnapshot::from_str("std/probe.gg", source).unwrap(),
        crate::source::SourceSnapshot::from_str("std/platform.gg", "").unwrap(),
    ])
    .unwrap();
    let cfg = crate::cfg::CfgContext::target_only(crate::TargetName::X86_64Linux);
    let builtins = ["std/probe.gg".to_owned(), "std/platform.gg".to_owned()].into();
    let modules = crate::modules::parse_modules(&sources, "", &cfg, &builtins)?;
    let names =
        crate::names::analyze_with_prefix("tests/platform", &Default::default(), &modules, None)?;
    let paths = Default::default();
    let model = Model::new(&modules, &names, &paths)?;
    super::super::check(
        &model,
        &sources,
        &EarlyConstTable::default(),
        None,
        cfg.target(),
    )
}

#[test]
fn platform_intrinsics_keep_all_signatures_inside_builtin_sources() {
    let checked = check("use std.platform.{reserve_aligned, commit, decommit, release, protect_guard, unprotect, wait, wake, entropy, zero, set_dump_policy, low_memory_hint, huge_page_hint}\n\
fn main() {\n\
    unsafe {\n\
        let range = reserve_aligned(uint(65536), uint(65536))\n\
        commit(range)\n\
        decommit(range)\n\
        protect_guard(range)\n\
        unprotect(range)\n\
        zero(range)\n\
        set_dump_policy(range, true)\n\
        huge_page_hint(range)\n\
        let woke = wake(uint(0), uint(1))\n\
        let matched = wait(uint(0), uint(1))\n\
        let bytes = entropy(uint(16))\n\
        let hint = low_memory_hint()\n\
        release(range)\n\
        _ = woke\n\
        _ = matched\n\
        _ = bytes\n\
        _ = hint\n\
    }\n\
}\n").expect("全部平台原语必须通过内建类型检查");
    let operations: Vec<_> = checked
        .bodies
        .iter()
        .flat_map(|body| {
            body.platform_operations
                .iter()
                .map(|operation| operation.kind)
        })
        .collect();
    use PlatformIntrinsic::*;
    assert_eq!(
        operations,
        [
            ReserveAligned,
            Commit,
            Decommit,
            ProtectGuard,
            Unprotect,
            Zero,
            SetDumpPolicy,
            HugePageHint,
            Wake,
            Wait,
            Entropy,
            LowMemoryHint,
            Release
        ]
    );
}

#[test]
fn platform_intrinsic_outside_unsafe_is_rejected_before_ir() {
    let errors =
        check("use std.platform.{commit}\nfn main() {\n    _ = commit(1)\n}\n").unwrap_err();
    assert_eq!(
        errors.iter().map(|error| error.code()).collect::<Vec<_>>(),
        [DiagnosticCode::InvalidExpression]
    );
    assert!(errors[0].message().contains("unsafe"));
}

#[test]
fn platform_intrinsic_argument_shape_is_checked() {
    for (source, expected) in [
        (
            "use std.platform.{commit}\nfn main() { unsafe { commit::[int](1) } }",
            "不接受类型实参",
        ),
        (
            "use std.platform.{commit}\nfn main() { unsafe { commit(1, 2) } }",
            "需要 1 个值实参",
        ),
        (
            "use std.platform.{commit}\nfn main() { let x: int = 1\n unsafe { _ = commit(x) } }",
            "必须是整数或布尔标量",
        ),
    ] {
        let errors = check(source).unwrap_err();
        assert_eq!(
            errors.iter().map(|error| error.code()).collect::<Vec<_>>(),
            [DiagnosticCode::InvalidExpression],
            "源码必须被拒绝：{source}"
        );
        assert!(
            errors
                .iter()
                .any(|error| error.message().contains(expected)),
            "诊断必须说明 `{expected}`：{errors:?}"
        );
    }
}
