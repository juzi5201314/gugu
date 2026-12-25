use super::{
    CompileRequest, Compiler, TargetName,
    harness::{Harness, put},
};
use gugu_runtime_world::hash::{HashFamily, HashOutput, Hasher};

fn compile(target: TargetName, source: &str) -> super::Compilation {
    let compiled =
        Compiler::shared().compile_to_lir(CompileRequest::single_file("main.gg", source, target));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    compiled
}

fn expected(text: &str, key: [u64; 2]) -> u64 {
    let mut hasher = Hasher::new();
    hasher.write_str(text);
    let HashOutput::Bits64(value) = hasher.finish(HashFamily::SipHash13 { key }) else {
        unreachable!()
    };
    value
}

#[test]
fn siphash13_matches_reference_at_word_and_tail_boundaries() {
    let compiled = compile(
        TargetName::X86_64Linux,
        include_str!("fixtures/secure_hashing.gg"),
    );
    let mut harness = Harness::new(&compiled);
    let mut memory = vec![0; 262144];
    for length in [0, 1, 7, 8, 9, 15, 16, 31, 64] {
        let text = "x".repeat(length);
        let key = [0x0706_0504_0302_0100, 0x0f0e_0d0c_0b0a_0908];
        let at = harness.allocate(&mut memory, length);
        memory[at as usize..at as usize + length].copy_from_slice(text.as_bytes());
        let string = harness.allocate(&mut memory, 16);
        put(&mut memory, string, at);
        put(&mut memory, string + 8, length as u64);
        assert_eq!(
            harness.invoke("main.gg", "digest", &[key[0], key[1], string], &mut memory),
            [expected(&text, key)],
            "长度 {length}"
        );
    }
}

#[expect(clippy::ptr_arg, reason = "签名与原生边界测试钩子一致")]
fn entropy(harness: &mut Harness<'_>, args: &[u64], memory: &mut Vec<u8>) -> Vec<u64> {
    let (operation, bytes, error) = harness.script.pop_front().expect("明确声明熵请求");
    assert_eq!(args[0], operation);
    let (buffer, capacity) = match operation {
        318 => {
            assert_eq!(args[3], 0);
            (args[1], args[2])
        }
        22 => (args[1], args[2]),
        23 => {
            assert_eq!((args[1], args[4]), (0, 2));
            (args[2], args[3])
        }
        _ => panic!("未知熵协议"),
    };
    assert!(bytes <= capacity && capacity <= 16);
    harness.calls.push((operation, vec![buffer, capacity]));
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

fn check_hash_projection_api(map: &str, method: &str, cursor: &str, item: &str) {
    let source = format!(
        "use std.collections.{{{map}, {cursor}}}\nfn main() {{\n\
         let map = {map}[int, string]::new();\n\
         let projected: {cursor}[int, string] = map.{method}();\n\
         let item: Option[{item}] = projected.next(); _ = item\n}}"
    );
    let compiled = Compiler::shared().compile_sema_for_test(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{map}.{method}: {:?}",
        compiled.diagnostics().items()
    );
}

#[test]
fn hash_projection_map_keys() {
    check_hash_projection_api("HashMap", "keys", "HashMapKeys", "int");
}

#[test]
fn hash_projection_map_values() {
    check_hash_projection_api("HashMap", "values", "HashMapValues", "string");
}

#[test]
fn hash_projection_secure_map_keys() {
    check_hash_projection_api("SecureHashMap", "keys", "HashMapKeys", "int");
}

#[test]
fn hash_projection_secure_map_values() {
    check_hash_projection_api("SecureHashMap", "values", "HashMapValues", "string");
}

fn check_hash_projection_rejects_other_field(map: &str, method: &str, wrong: &str) {
    let actual = if method == "keys" { "int" } else { "string" };
    let source = format!(
        "use std.collections.{{{map}}}\nfn main() {{ let map = {map}[int, string]::new();\n\
         let wrong: Option[{wrong}] = map.{method}().next(); _ = wrong }}"
    );
    let compiled = Compiler::shared().compile_sema_for_test(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ));
    assert!(!compiled.is_success());
    assert!(
        compiled.diagnostics().items().iter().any(|diagnostic| {
            diagnostic.code() == crate::DiagnosticCode::InvalidExpression
                && diagnostic.message() == format!("类型不一致：{actual} 与 {wrong}")
        }),
        "{map}.{method}: {:?}",
        compiled.diagnostics().items()
    );
}

#[test]
fn hash_projection_keys_reject_value_type() {
    check_hash_projection_rejects_other_field("HashMap", "keys", "string");
}

#[test]
fn hash_projection_values_reject_key_type() {
    check_hash_projection_rejects_other_field("SecureHashMap", "values", "int");
}

fn check_hash_projections(target: TargetName) {
    let compiled = compile(
        target,
        include_str!("../../../../ci/e2e/fixtures/hash_projected_cursors.gg"),
    );
    assert!(
        compiled
            .diagnostics()
            .items()
            .iter()
            .all(|diagnostic| { diagnostic.severity() != crate::Severity::Warning }),
        "{target}: {:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    harness.bridge_hook = Some(entropy);
    let mut memory = vec![0; 262144];
    for (entry, calls) in [("plain_projections", 0), ("secure_projections", 1)] {
        harness.reset_for_next_call(&mut memory);
        harness
            .script
            .extend(std::iter::repeat_n((318, 16, 0), calls));
        assert_eq!(
            harness.invoke("main.gg", entry, &[], &mut memory),
            [1],
            "{target}: {entry}"
        );
        assert!(harness.script.is_empty());
        assert_eq!(
            harness.calls.len(),
            calls,
            "{target}: {entry}: projections do not construct hashers"
        );
        assert!(harness.allocations.is_empty());
    }
}

#[test]
fn hash_projection_snapshots_x64() {
    check_hash_projections(TargetName::X86_64Linux);
}

#[test]
fn hash_projection_snapshots_a64() {
    check_hash_projections(TargetName::Aarch64Linux);
}

fn check_hash_batch_api(ty: &str, map: bool, constructor: bool) {
    let (parameters, entries) = if map {
        ("int, int", "[(1, 2)]")
    } else {
        ("int", "[1]")
    };
    let operation = if constructor {
        format!("let collection = {ty}[{parameters}]::from_slice(&entries); _ = collection.len()")
    } else {
        format!(
            "let collection = {ty}[{parameters}]::new(); collection.extend_from_slice(&entries)"
        )
    };
    let source = format!(
        "use std.collections.{{{ty}}}\nfn main() {{ let entries = {entries}; {operation} }}"
    );
    let compiled = Compiler::shared().compile_sema_for_test(CompileRequest::single_file(
        "main.gg",
        source,
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{ty}: {:?}",
        compiled.diagnostics().items()
    );
}

#[test]
fn hash_batch_map_from_slice() {
    check_hash_batch_api("HashMap", true, true);
}
#[test]
fn hash_batch_map_extend() {
    check_hash_batch_api("HashMap", true, false);
}
#[test]
fn hash_batch_set_from_slice() {
    check_hash_batch_api("HashSet", false, true);
}
#[test]
fn hash_batch_set_extend() {
    check_hash_batch_api("HashSet", false, false);
}
#[test]
fn hash_batch_secure_map_from_slice() {
    check_hash_batch_api("SecureHashMap", true, true);
}
#[test]
fn hash_batch_secure_map_extend() {
    check_hash_batch_api("SecureHashMap", true, false);
}
#[test]
fn hash_batch_secure_set_from_slice() {
    check_hash_batch_api("SecureHashSet", false, true);
}
#[test]
fn hash_batch_secure_set_extend() {
    check_hash_batch_api("SecureHashSet", false, false);
}

fn check_hash_batch(target: TargetName) {
    let compiled = compile(
        target,
        include_str!("../../../../ci/e2e/fixtures/hash_batch.gg"),
    );
    assert!(
        compiled
            .diagnostics()
            .items()
            .iter()
            .all(|diagnostic| diagnostic.severity() != crate::Severity::Warning),
        "{target}: {:?}",
        compiled.diagnostics().items()
    );
    let mut harness = Harness::new(&compiled);
    harness.bridge_hook = Some(entropy);
    let mut memory = vec![0; 262144];
    for (entry, calls) in [("plain_values", 0), ("secure_values", 4)] {
        harness.reset_for_next_call(&mut memory);
        harness
            .script
            .extend(std::iter::repeat_n((318, 16, 0), calls));
        assert_eq!(
            harness.invoke("main.gg", entry, &[], &mut memory),
            [1],
            "{target}: {entry}"
        );
        assert!(harness.script.is_empty());
        assert_eq!(
            harness.calls.len(),
            calls,
            "{target}: {entry}: only secure constructors request entropy"
        );
        assert!(harness.allocations.is_empty());
    }
    for (entry, calls) in [
        ("map_guard", 0),
        ("set_guard", 0),
        ("secure_map_guard", 1),
        ("secure_set_guard", 1),
    ] {
        for empty in [false, true] {
            harness.reset_for_next_call(&mut memory);
            harness
                .script
                .extend(std::iter::repeat_n((318, 16, 0), calls));
            let error = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                harness.invoke("main.gg", entry, &[u64::from(empty)], &mut memory)
            }))
            .expect_err("batch write during scoped view must panic");
            let message = error.downcast_ref::<String>().expect("runtime panic");
            assert!(
                message.contains("Runtime(Panic): map write during scoped view"),
                "{target}: {entry}: empty={empty}: {message}"
            );
            assert!(harness.script.is_empty());
        }
    }
}

#[test]
fn hash_batch_contracts_x64() {
    check_hash_batch(TargetName::X86_64Linux);
}
#[test]
fn hash_batch_contracts_a64() {
    check_hash_batch(TargetName::Aarch64Linux);
}

#[test]
fn secure_collections_share_identity_and_snapshot_their_contents() {
    let compiled = compile(
        TargetName::X86_64Linux,
        include_str!("fixtures/secure_collections.gg"),
    );
    let mut harness = Harness::new(&compiled);
    harness.bridge_hook = Some(entropy);
    harness.script.extend([(318, 16, 0), (318, 16, 0)]);
    let mut memory = vec![0; 262144];
    assert_eq!(
        harness.invoke("main.gg", "collections", &[], &mut memory),
        [1]
    );
    assert!(harness.script.is_empty());
    assert!(harness.allocations.is_empty());
    assert_eq!(harness.freed.len(), 2);
    for (buffer, bytes) in harness.freed {
        assert_eq!(bytes, 16);
        assert!(
            memory[buffer as usize..(buffer + bytes) as usize]
                .iter()
                .all(|byte| *byte == 0)
        );
    }
}

fn platform_entropy(target: TargetName, operation: u64) {
    let compiled = compile(target, include_str!("fixtures/secure_hashing.gg"));
    let mut harness = Harness::new(&compiled);
    harness.bridge_hook = Some(entropy);
    if operation != 23 {
        harness.script.push_back((operation, 16, 4));
    }
    harness.script.push_back((operation, 16, 0));
    let mut memory = vec![0; 262144];
    assert_eq!(
        harness.invoke("main.gg", "random_digest", &[], &mut memory),
        [expected("secure", [u64::from_le_bytes([7; 8]); 2])]
    );
    assert!(harness.script.is_empty());
    assert!(harness.allocations.is_empty());
}

#[test]
fn secure_hasher_reads_linux_entropy_and_retries_interruption() {
    platform_entropy(TargetName::X86_64Linux, 318);
}

#[test]
fn secure_hasher_reads_windows_entropy() {
    platform_entropy(TargetName::X86_64Windows, 23);
}

#[test]
fn secure_hasher_reads_darwin_entropy_and_retries_interruption() {
    platform_entropy(TargetName::X86_64Macos, 22);
}

#[test]
fn secure_hasher_completes_short_reads_and_rejects_os_failures() {
    let compiled = compile(
        TargetName::X86_64Linux,
        include_str!("fixtures/secure_hashing.gg"),
    );
    let mut harness = Harness::new(&compiled);
    harness.bridge_hook = Some(entropy);
    harness.script.extend([(318, 8, 0), (318, 8, 0)]);
    let mut memory = vec![0; 262144];
    assert_eq!(
        harness.invoke("main.gg", "random_digest", &[], &mut memory),
        [expected("secure", [u64::from_le_bytes([7; 8]); 2])]
    );
    assert_eq!(harness.calls[0].1[1], 16);
    assert_eq!(harness.calls[1].1, [harness.calls[0].1[0] + 8, 8]);
    assert!(harness.allocations.is_empty());

    let mut harness = Harness::new(&compiled);
    harness.bridge_hook = Some(entropy);
    harness.script.push_back((318, 16, 5));
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        harness.invoke("main.gg", "random_digest", &[], &mut memory)
    }))
    .expect_err("系统熵失败不得生成可用的固定密钥");
    let message = panic.downcast_ref::<String>().expect("解释器 panic 文本");
    assert!(message.contains("系统随机源不可用"), "{message}");
    assert!(harness.script.is_empty());
}
