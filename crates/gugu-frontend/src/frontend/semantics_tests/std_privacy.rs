use super::{CompileRequest, Compiler, TargetName};

#[test]
fn private_std_paths_reject_imports_reexports_and_direct_calls() {
    for source in [
        "use std.platform as platform\nfn main() {}",
        "use std.platform.{commit}\nfn main() {}",
        "pub use std.platform as platform\nfn main() {}",
        "use std.{platform}\nfn main() {}",
        "pub use std.{platform as platform_alias}\nfn main() {}",
        "use std.runtime.{platform}\nfn main() {}",
        "use std.runtime.platform as platform\nfn main() {}",
        "fn main() { unsafe { std.platform.commit(1) } }",
        "use std as library\nfn main() { unsafe { library.platform.commit(1) } }",
    ] {
        let output = Compiler::shared().compile_sema_for_test(CompileRequest::single_file(
            "main.gg",
            source,
            TargetName::X86_64Linux,
        ));
        assert!(!output.is_success(), "私有实现路径必须被拒绝：{source}");
        assert!(
            output
                .diagnostics()
                .items()
                .iter()
                .any(|error| error.code() == crate::DiagnosticCode::ReservedName),
            "{source}: {:?}",
            output.diagnostics().items()
        );
        assert!(output.image_plan().is_none());
    }
}

#[test]
fn public_runtime_and_signal_facades_remain_importable() {
    let output = Compiler::shared().compile_full_for_test(CompileRequest::single_file(
        "main.gg",
        "use std.runtime as runtime\nuse std.signal as signal\nfn main() {}",
        TargetName::X86_64Windows,
    ));
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    assert!(output.image_plan().is_some());
}
