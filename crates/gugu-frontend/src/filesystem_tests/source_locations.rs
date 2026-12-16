use super::{CompileRequest, Compiler, TargetName, harness::Harness, printing::capture};

#[test]
fn source_locations_preserve_caller_locals_on_linux() {
    check_source_locations(TargetName::X86_64Linux);
}

#[test]
fn source_locations_preserve_caller_locals_on_windows() {
    check_source_locations(TargetName::X86_64Windows);
}

#[test]
fn source_locations_preserve_caller_locals_on_macos() {
    check_source_locations(TargetName::Aarch64Macos);
}

fn check_source_locations(target: TargetName) {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/source_locations.gg"),
        target,
    ));
    assert!(
        compiled.is_success(),
        "{target}: {:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    harness.machine_hook = Some(capture);
    harness.invoke("main.gg", "main", &[], &mut vec![0; 65536]);
    let output: Vec<u8> = harness
        .calls
        .into_iter()
        .filter(|(fd, _)| *fd == 1)
        .flat_map(|(_, bytes)| bytes.into_iter().map(|byte| byte as u8))
        .collect();
    assert_eq!(
        String::from_utf8(output).unwrap(),
        concat!(
            "main.gg:24:5\nmain.gg:10:47\nmain.gg\n23\n13\nmain.gg:25:15\n",
            "main.gg:28:5|12\nmain.gg:29:5|7\nmain.gg:30:5|8\n",
            "main.gg:31:5|15\nmain.gg:32:11|16\n",
        ),
        "{target}"
    );
}

#[test]
fn generated_fragments_keep_lexical_owners_and_distinct_call_sites() {
    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/expanded_owners.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 65536];
    assert_eq!(
        harness.invoke("main.gg", "captures", &[], &mut memory),
        [568]
    );
    harness.reset_for_next_call(&mut memory);
    assert_eq!(harness.invoke("main.gg", "stored", &[], &mut memory), [12]);
}

#[test]
fn tracked_indirect_calls_fail_before_codegen() {
    for (source, line) in [
        (include_str!("fixtures/track_caller_generic_value.gg"), 11),
        (
            include_str!("fixtures/track_caller_conditional_value.gg"),
            8,
        ),
        (include_str!("fixtures/track_caller_erased_method.gg"), 15),
        (include_str!("fixtures/track_caller_late_method.gg"), 12),
    ] {
        let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
            "main.gg",
            source,
            TargetName::X86_64Linux,
        ));
        let diagnostics = compiled.diagnostics().items();
        assert!(!compiled.is_success());
        assert!(
            diagnostics.iter().any(|diagnostic| {
                diagnostic.code() == crate::DiagnosticCode::InvalidExpression
                    && diagnostic.message().contains("#[track_caller]")
                    && diagnostic.span().is_some_and(|span| span.line() == line)
            }),
            "{diagnostics:?}"
        );
    }
}

#[test]
fn tracked_assert_delivers_all_location_lanes_on_windows() {
    use crate::lir::body::{CallTarget, RuntimeCall};

    let compiled = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/track_caller_assert.gg"),
        TargetName::X86_64Windows,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    harness.call_hook = Some(|_, target, args, memory| {
        if !matches!(target, CallTarget::Runtime(RuntimeCall::Panic)) {
            return None;
        }
        let &[message, len, file, file_len, line, column] = args else {
            panic!("panic 入口必须交付完整的六个 ABI 车道：{args:?}");
        };
        assert_eq!(
            &memory[message as usize..(message + len) as usize],
            b"assertion failed"
        );
        assert_eq!((file_len, line, column), (7, 12, 5));
        assert_eq!(
            &memory[file as usize..(file + file_len) as usize],
            b"main.gg"
        );
        std::panic::panic_any(super::root_trace::InterpretedPanic);
    });
    let failure = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        harness.invoke("main.gg", "main", &[], &mut vec![0; 65536]);
    }))
    .expect_err("失败的 assert 必须进入 panic");
    assert!(
        failure.is::<super::root_trace::InterpretedPanic>(),
        "{failure:?}"
    );
}
