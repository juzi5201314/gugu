use super::{CompileRequest, Compiler, TargetName, harness::Harness};
use crate::lir::body::{CallTarget, RuntimeCall};

#[test]
fn arena_constructor_aliases_preserve_argument_counts() {
    let output = Compiler::shared().compile_sema_for_test(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/arena_invalid_arguments.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(!output.is_success());
    assert_eq!(
        output
            .diagnostics()
            .items()
            .iter()
            .filter(|error| { error.message().contains("个容量实参") })
            .count(),
        4,
        "{:?}",
        output.diagnostics().items()
    );
}

#[test]
fn arena_constructors_and_inferred_allocations_reach_x64_image() {
    arena_constructors_and_inferred_allocations(TargetName::X86_64Linux);
}

#[test]
fn arena_constructors_and_inferred_allocations_reach_a64_image() {
    arena_constructors_and_inferred_allocations(TargetName::Aarch64Macos);
}

fn arena_constructors_and_inferred_allocations(target: TargetName) {
    let output = Compiler::shared().compile_full_for_test(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/arena_inferred_allocations.gg"),
        target,
    ));
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    assert!(output.image_plan().is_some());
    let mut harness = Harness::new(&output);
    harness.call_hook = Some(arena_calls);
    let mut memory = vec![0; 65536];
    assert_eq!(harness.invoke("main.gg", "answer", &[], &mut memory), [42]);
    let constructors: Vec<_> = harness
        .calls
        .iter()
        .filter(|(kind, _)| *kind == 0)
        .map(|(_, args)| args.as_slice())
        .collect();
    assert_eq!(constructors, [&[0, 0], &[32, 0], &[0, 1], &[64, 1]]);
    for kind in [1, 2] {
        assert_eq!(
            harness
                .calls
                .iter()
                .filter(|(call, _)| *call == kind)
                .count(),
            2
        );
    }
}

#[expect(clippy::ptr_arg, reason = "签名需与 call_hook 一致")]
fn arena_calls(
    harness: &mut Harness<'_>,
    target: &CallTarget,
    args: &[u64],
    memory: &mut Vec<u8>,
) -> Option<Vec<u64>> {
    use super::harness::{put, word};
    match target {
        CallTarget::Runtime(RuntimeCall::ArenaNew) => {
            assert_eq!(args.len(), 2);
            let region = harness.allocate(memory, 16);
            put(memory, region, args[1]);
            harness.calls.push((0, args.to_vec()));
            Some(vec![region])
        }
        CallTarget::Runtime(call @ (RuntimeCall::ArenaAlloc | RuntimeCall::ArenaAllocSync)) => {
            assert_eq!(args.len(), 4);
            let shared = u64::from(*call == RuntimeCall::ArenaAllocSync);
            assert_eq!(word(memory, args[0]), shared);
            assert_eq!(&args[2..], &[8, 8]);
            harness.calls.push((1 + shared, args.to_vec()));
            Some(vec![harness.allocate(memory, 8)])
        }
        _ => None,
    }
}
