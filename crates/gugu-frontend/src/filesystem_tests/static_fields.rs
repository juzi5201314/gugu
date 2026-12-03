use super::{CompileRequest, Compiler, TargetName, harness::Harness, printing};
use crate::lir::body::{CallTarget, RuntimeCall};

#[expect(clippy::ptr_arg, reason = "签名需与 call_hook 一致")]
fn register_static(
    harness: &mut Harness<'_>,
    target: &CallTarget,
    args: &[u64],
    memory: &mut Vec<u8>,
) -> Option<Vec<u64>> {
    if *target != CallTarget::Runtime(RuntimeCall::StaticRootRegister) {
        return None;
    }
    assert_eq!(super::harness::word(memory, args[0]), 0);
    assert_eq!(args[2], 1);
    harness.close_requests.push(args.to_vec());
    Some(Vec::new())
}

#[test]
fn static_fields_support_read_write_borrow_and_method_calls() {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/static_fields.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    harness.call_hook = Some(register_static);
    harness.machine_hook = Some(printing::capture);
    harness.invoke("main.gg", "main", &[], &mut vec![0; 262144]);
    assert_eq!(harness.close_requests.len(), 1, "同一静态槽只登记一次");
    let text: Vec<_> = harness
        .calls
        .into_iter()
        .flat_map(|(_, bytes)| bytes.into_iter().map(|byte| byte as u8))
        .collect();
    assert_eq!(text, b"g:9\nchanged:42\n7\n");
}

#[test]
fn static_fields_keep_constant_place_and_alignment_rules() {
    for source in [
        "struct Cfg { n: int }\nconst CFG: Cfg = Cfg { n: 1 }\nfn main() { CFG.n = 2 }",
        "struct Cfg { n: int }\nconst CFG: Cfg = Cfg { n: 1 }\nfn main() { _ = &CFG.n }",
        "#[repr(packed)] struct Cfg { a: byte, n: int }\nstatic CFG: Cfg = Cfg { a: 0, n: 1 }\nfn main() { _ = &CFG.n }",
    ] {
        let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
            "main.gg",
            source,
            TargetName::X86_64Linux,
        ));
        assert!(!compiled.is_success(), "{source}");
    }
}
