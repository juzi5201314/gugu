use super::{CompileRequest, Compiler, TargetName, harness::Harness};

fn compile(target: TargetName) -> super::Compilation {
    let compilation = Compiler::shared().compile_to_lir(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/random.gg"),
        target,
    ));
    assert!(
        compilation.is_success(),
        "{:?}",
        compilation.diagnostics().items()
    );
    compilation
}

#[test]
fn seeded_random_has_stable_sequences_and_valid_samples() {
    let compiled = compile(TargetName::X86_64Linux);
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 262144];
    // xoshiro256++ 的公开参考序列，种子用 SplitMix64 展开。
    for (count, expected) in [
        (1, 14971601782005023387),
        (2, 13781649495232077965),
        (3, 1847458086238483744),
        (4, 13765271635752736470),
    ] {
        assert_eq!(
            harness.invoke("main.gg", "sequence", &[1, count], &mut memory),
            [expected]
        );
    }
    assert_eq!(harness.invoke("main.gg", "samples", &[], &mut memory), [1]);
    // seed=0 的前六个输出落在拒绝区间，必须消费第七个输出。
    assert_eq!(
        harness.invoke("main.gg", "rejected_samples", &[], &mut memory),
        [6590051340644581997]
    );
}

#[expect(clippy::ptr_arg, reason = "签名与原生边界测试钩子一致")]
fn entropy(harness: &mut Harness<'_>, args: &[u64], memory: &mut Vec<u8>) -> Vec<u64> {
    let (operation, bytes, error) = harness.script.pop_front().expect("明确声明熵请求");
    assert_eq!(args[0], operation);
    let (buffer, capacity) = if operation == 23 {
        (args[2], args[3])
    } else {
        (args[1], args[2])
    };
    assert!(bytes <= capacity);
    if error == 0 {
        memory[buffer as usize..(buffer + bytes) as usize].fill(7);
    }
    vec![
        if operation == 318 && error == 0 {
            bytes
        } else {
            0
        },
        error,
    ]
}

#[test]
fn system_random_retries_short_reads_and_returns_os_errors() {
    let compiled = compile(TargetName::X86_64Linux);
    let mut harness = Harness::new(&compiled);
    harness.bridge_hook = Some(entropy);
    let mut memory = vec![0; 262144];
    harness
        .script
        .extend([(318, 0, 4), (318, 4, 0), (318, 5, 0)]);
    assert_eq!(
        harness.invoke("main.gg", "system_bytes", &[9], &mut memory),
        [2311]
    );
    harness.script.push_back((318, 0, 5));
    assert_eq!(
        harness.invoke("main.gg", "system_bytes", &[9], &mut memory),
        [5]
    );
    harness.script.push_back((318, 8, 0));
    let actual = harness.invoke("main.gg", "system_seed", &[], &mut memory);
    let expected = harness.invoke(
        "main.gg",
        "sequence",
        &[u64::from_le_bytes([7; 8]), 1],
        &mut memory,
    );
    assert_eq!(actual, expected);
    harness.script.extend([(318, 4, 0), (318, 0, 5)]);
    assert_eq!(
        harness.invoke(
            "main.gg",
            "failed_fill_preserves_destination",
            &[],
            &mut memory
        ),
        [1]
    );
    assert!(harness.script.is_empty());
    assert!(harness.allocations.is_empty());
}

fn system_random_platform_entropy_protocol(target: TargetName, operation: u64) {
    let compiled = compile(target);
    let mut harness = Harness::new(&compiled);
    harness.bridge_hook = Some(entropy);
    harness.script.push_back((operation, 9, 0));
    let mut memory = vec![0; 262144];
    assert_eq!(
        harness.invoke("main.gg", "system_bytes", &[9], &mut memory),
        [2311]
    );
    assert!(harness.script.is_empty());
    assert!(harness.allocations.is_empty());
}

#[test]
fn system_random_uses_macos_entropy_protocol() {
    system_random_platform_entropy_protocol(TargetName::X86_64Macos, 22);
}

#[test]
fn system_random_uses_windows_entropy_protocol() {
    system_random_platform_entropy_protocol(TargetName::X86_64Windows, 23);
}
