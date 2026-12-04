use super::*;
use crate::runtime::RuntimeMachineOp;

const APPLICATION: &str = "C:/Windows/System32/cmd.exe";
const EXECUTABLE: &str = r"C:\Windows\System32\cmd.exe";

fn write_wide(memory: &mut [u8], address: u64, value: &str) {
    let at = usize::try_from(address).unwrap();
    for (index, unit) in value.encode_utf16().chain([0]).enumerate() {
        memory[at + index * 2..at + index * 2 + 2].copy_from_slice(&unit.to_le_bytes());
    }
}

fn wide(memory: &[u8], address: u64) -> String {
    let units: Vec<_> = memory[usize::try_from(address).unwrap()..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&bytes| u16::from_le_bytes(bytes))
        .take_while(|&unit| unit != 0)
        .collect();
    String::from_utf16(&units).unwrap()
}

fn inspect_arguments(h: &mut Harness<'_>, memory: &mut Vec<u8>, config: u64) {
    assert_eq!(wide(memory, word(memory, config)), APPLICATION);
    assert_eq!(wide(memory, word(memory, config + 24)), r"C:\base");
    let command = word(memory, config + 8);
    let (tail, arguments): (&str, &[&str]) = match h.now {
        1000 => (r#"/c "echo child-out""#, &["/c", "echo child-out"]),
        1001 => ("/c echo hello-args", &["/c", "echo", "hello-args"]),
        1002 => (
            concat!(
                r#"/c "" "a b" x\"y tail\ 汉字🙂 "space tail\\" "a\\\" b" "a"#,
                "\t",
                r#"b""#
            ),
            &[
                "/c",
                "",
                "a b",
                "x\"y",
                "tail\\",
                "汉字🙂",
                "space tail\\",
                "a\\\" b",
                "a\tb",
            ],
        ),
        1003 => (
            r#"/c "" "a b" x\"y tail\"#,
            &["/c", "", "a b", "x\"y", "tail\\"],
        ),
        1004 => (
            concat!(r#"/c 汉字🙂 "space tail\\" "a\\\" b" "a"#, "\t", r#"b""#),
            &["/c", "汉字🙂", "space tail\\", "a\\\" b", "a\tb"],
        ),
        other => panic!("未登记参数场景 {other}"),
    };
    assert_eq!(wide(memory, command), format!("\"{EXECUTABLE}\" {tail}"));
    let parsed = h.invoke(CONTEXT, "parse_command_line", &[command, 512, 2304], memory);
    assert_eq!(parsed[0], u64::try_from(arguments.len() + 1).unwrap());
    for (index, expected) in std::iter::once(&EXECUTABLE).chain(arguments).enumerate() {
        assert_eq!(
            wide(
                memory,
                word(memory, 512 + u64::try_from(index).unwrap() * 8)
            ),
            *expected
        );
    }
}

#[expect(clippy::ptr_arg, reason = "签名需与 machine_hook 一致")]
fn machine(
    _: &mut Harness<'_>,
    op: RuntimeMachineOp,
    args: &[u64],
    memory: &mut Vec<u8>,
) -> Vec<u64> {
    match op {
        RuntimeMachineOp::StartupCall => {
            let destination = word(memory, args[1] + 8);
            write_wide(memory, destination, r"C:\base");
            put(memory, args[1] + 24, 55);
            vec![0]
        }
        RuntimeMachineOp::EnvironmentSymbol => vec![100 + args[0]],
        RuntimeMachineOp::ProcessWorker => vec![200],
        _ => panic!("未登记进程边界 {op:?}"),
    }
}

fn bridge(h: &mut Harness<'_>, args: &[u64], memory: &mut Vec<u8>) -> Vec<u64> {
    let packet = args[1];
    match word(memory, packet) {
        100 => put(memory, packet + 128, 2048),
        101 => put(memory, packet + 128, 1),
        200 => {
            let request = word(memory, packet + 16);
            let op = word(memory, request);
            if op == 0 {
                let config = word(memory, request + 8);
                inspect_arguments(h, memory, config);
                put(memory, request + 80, 2);
            } else {
                assert!((1..=3).contains(&op));
                let sequence = word(memory, 3504);
                let handle = sequence + 71;
                put(memory, 3504, sequence + 2);
                put(memory, request + 72, handle);
                put(memory, request + 24, handle + 1);
            }
        }
        symbol => panic!("未登记原生入口 {symbol}"),
    }
    vec![0, 0]
}

#[test]
fn windows_spawn_preserves_a_spaced_command_argument() {
    check_arguments(0, false);
}

#[test]
fn windows_output_preserves_a_spaced_command_argument() {
    check_arguments(0, true);
}

#[test]
fn windows_spawn_preserves_separate_command_arguments() {
    check_arguments(1, false);
}

#[test]
fn windows_output_preserves_separate_command_arguments() {
    check_arguments(1, true);
}

#[test]
fn windows_spawn_preserves_escaped_and_unicode_arguments() {
    check_arguments(2, false);
}

#[test]
fn windows_output_preserves_empty_spaced_and_escaped_arguments() {
    check_arguments(3, true);
}

#[test]
fn windows_output_preserves_unicode_quoted_slashes_and_tabs() {
    check_arguments(4, true);
}

fn check_arguments(which: u64, capture: bool) {
    let output = protocol_source(
        TargetName::X86_64Windows,
        include_str!("fixtures/windows_arguments.gg"),
    );
    let mut h = output.harness();
    let mut memory = vec![0; 1048576];
    h.now = 1000 + which;
    h.machine_hook = Some(machine);
    h.bridge_hook = Some(bridge);
    write_wide(&mut memory, 1024, "parent.exe");
    h.invoke(CONTEXT, "boot", &[0, 1024], &mut memory);
    h.script
        .extend((0..if capture { 8 } else { 3 }).map(|_| (2, 0, 0)));
    assert_eq!(
        h.invoke(
            "main.gg",
            "launch",
            &[which, u64::from(capture)],
            &mut memory
        ),
        [1]
    );
    assert!(h.script.is_empty());
    h.invoke(CONTEXT, "shutdown", &[], &mut memory);
    assert!(h.allocations.is_empty());
}
