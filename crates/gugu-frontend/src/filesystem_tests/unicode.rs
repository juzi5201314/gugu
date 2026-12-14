use super::{CompileRequest, Compiler, TargetName, harness::Harness, named};

fn check_unicode_full_casing_and_segment_boundaries() {
    let output = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/unicode.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    let mut harness = Harness::new(&output);
    let mut memory = vec![0; 262144];
    for (entry, input, args, expected) in [
        ("lower_probe", "", &[][..], ""),
        ("lower_probe", "abc123", &[], "abc123"),
        ("lower_probe", "ABC茶", &[], "abc茶"),
        ("upper_probe", "茶🍵Z", &[], "茶🍵Z"),
        ("fold_probe", "茶\0🍵", &[], "茶\0🍵"),
        ("upper_probe", "@AZ[\0`az{\u{7f}", &[], "@AZ[\0`AZ{\u{7f}"),
        ("fold_probe", "@AZ[\0`az{\u{7f}", &[], "@az[\0`az{\u{7f}"),
        (
            "lower_probe",
            "A'Σ AΣ'B A\u{301}Σ",
            &[],
            "a'ς aσ'b a\u{301}ς",
        ),
        (
            "fold_probe",
            "A'Σ AΣ'B A\u{301}Σ",
            &[],
            "a'σ aσ'b a\u{301}σ",
        ),
        (
            "lower_probe",
            "ABC İ ΟΣ ΟΣΑ ΟΣ\u{301}",
            &[],
            "abc i\u{307} ος οσα ος\u{301}",
        ),
        (
            "lower_probe",
            "ΣΣ Σ'Σ AΣ'B A.Σ AΣ:1 1Σ AΣ\u{345}Z A\u{345}Σ Σ\u{301}A",
            &[],
            "σς σ'ς aσ'b a.ς aς:1 1σ aσ\u{345}z a\u{345}ς σ\u{301}a",
        ),
        (
            "upper_probe",
            "Aßx 茶Σ ﬃ İst ΣΣΣ",
            &[],
            "ASSX 茶Σ FFI İST ΣΣΣ",
        ),
        (
            "fold_probe",
            "Aßx 茶Σ ﬃ İst ΣΣΣ",
            &[],
            "assx 茶σ ffi i\u{307}st σσσ",
        ),
        ("upper_probe", "Straße ﬃ iı", &[], "STRASSE FFI II"),
        ("fold_probe", "Straße ẞ Σς İ", &[], "strasse ss σσ i\u{307}"),
        ("segment_probe", "", &[0][..], ""),
        (
            "segment_probe",
            "a\u{301}🇨🇳🇺🇸👩\u{200d}👩\u{200d}👧\u{200d}👦\r\n",
            &[0],
            "[a\u{301}][🇨🇳][🇺🇸][👩\u{200d}👩\u{200d}👧\u{200d}👦][\r\n]",
        ),
        ("segment_probe", "각क्क", &[0], "[각][क्क]"),
        (
            "segment_probe",
            "can't 12,345.6 אב\"גד a_b",
            &[1],
            "[can't][ ][12,345.6][ ][אב\"גד][ ][a_b]",
        ),
        (
            "segment_probe",
            "a\u{301} b\r\nc",
            &[1],
            "[a\u{301}][ ][b][\r\n][c]",
        ),
        (
            "segment_probe",
            "\0A\r\n\u{7f}a\u{301}👩\u{200d}🔬",
            &[0],
            "[\0][A][\r\n][\u{7f}][a\u{301}][👩\u{200d}🔬]",
        ),
        (
            "segment_probe",
            "a:b 7;8\"ab\"\u{7f}z\u{301}_2",
            &[1],
            "[a:b][ ][7;8][\"][ab][\"][\u{7f}][z\u{301}_2]",
        ),
        ("segment_probe", "", &[2], "[]"),
        (
            "segment_probe",
            "a\r\nb\u{b}c\u{c}d\u{85}e\u{2028}f\u{2029}g\r",
            &[2],
            "[a\r\n][b\u{b}][c\u{c}][d\u{85}][e\u{2028}][f\u{2029}][g\r]",
        ),
    ] {
        let result = harness.text(named(&output, entry), input, args, &mut memory);
        let start = result[0] as usize;
        assert_eq!(
            &memory[start..start + result[1] as usize],
            expected.as_bytes(),
            "{entry}({input:?}, {args:?})"
        );
    }
}

fn check_boundaries(vectors: &str, kind: u64) {
    let output = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/unicode_boundaries.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    let mut harness = Harness::new(&output);
    let mut memory = vec![0; 262144];
    let probe = named(&output, "boundary_probe");
    let mut input = String::new();
    let mut boundaries = Vec::new();
    for (index, line) in vectors.lines().enumerate() {
        let body = line.split('#').next().unwrap().trim();
        if body.is_empty() {
            continue;
        }
        input.clear();
        boundaries.clear();
        for token in body.split_whitespace() {
            match token {
                "÷" => {
                    boundaries.push(input.len());
                }
                "×" => {}
                scalar => {
                    let scalar = char::from_u32(u32::from_str_radix(scalar, 16).unwrap()).unwrap();
                    input.push(scalar);
                }
            }
        }
        for boundary in boundaries.windows(2) {
            let result = harness.text(probe, &input[boundary[0]..], &[kind], &mut memory);
            assert_eq!(
                result,
                [u64::try_from(boundary[1] - boundary[0]).unwrap()],
                "Unicode 17 第 {} 行：{line}，起点 {}",
                index + 1,
                boundary[0]
            );
        }
    }
}

#[test]
fn unicode_conformance() {
    check_unicode_full_casing_and_segment_boundaries();
    check_boundaries(include_str!("fixtures/GraphemeBreakTest.txt"), 0);
    check_boundaries(include_str!("fixtures/WordBreakTest.txt"), 1);
}

#[test]
fn unicode_public_api_preserves_values_and_utf16_errors() {
    let output = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/unicode_api.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    let mut harness = Harness::new(&output);
    let mut memory = vec![0; 262144];
    assert!(
        harness
            .invoke("main.gg", "main", &[], &mut memory)
            .is_empty()
    );
}

#[test]
fn unicode_public_api_reaches_windows_image() {
    let output = Compiler::shared().compile_full_for_test(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/unicode_api.gg"),
        TargetName::X86_64Windows,
    ));
    assert!(output.is_success(), "{:?}", output.diagnostics().items());
    assert!(output.image_plan().is_some());
}
