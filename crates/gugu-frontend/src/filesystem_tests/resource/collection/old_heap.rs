//! 固定满块账本触发扩容，再用两个 arena 的小图验证标记与清扫。
use super::*;

const SECOND_ARENA: u64 = 4194304;
const DIRECTORY: u64 = 73728;

fn pin_harness() -> ResourceHarness<'static> {
    static OUTPUT: std::sync::OnceLock<Compilation> = std::sync::OnceLock::new();
    let output = OUTPUT.get_or_init(|| {
        let output = Compiler::shared()
            .for_interpreter(RUNTIME_ENTRIES)
            .compile_to_lir(CompileRequest::single_file(
                "main.gg",
                include_str!("../../../../../gugu-compiler/tests/fixtures/pin.gg"),
                TargetName::X86_64Linux,
            ));
        assert!(output.is_success(), "{:?}", output.diagnostics().items());
        output
    });
    ResourceHarness::new(output)
}

#[test]
fn old_heap_growth_preserves_cross_arena_roots_and_reclaims_unreachable_objects() {
    let mut h = pin_harness();
    h.gc_config = CONFIG;
    h.block_budget = 32768;
    let (mut memory, meta) = graph_memory(&mut h);
    memory.resize((SECOND_ARENA + 2097152 + 65536) as usize, 0);
    // 满块状态由固定账本提供，不分配数万对象来达到边界。
    for block in 0..64 {
        let at = (meta + 55576 + block * 64 + 56) as usize;
        memory[at..at + 4].copy_from_slice(&0_u32.to_le_bytes());
    }
    h.reserve_script.extend([SECOND_ARENA, DIRECTORY]);
    let payload = h.run(
        "collect",
        "coordinator_allocate",
        &[COORDINATOR, 16, 16, 1, 2, 2],
        &mut memory,
    )[0];
    assert_eq!(payload, SECOND_ARENA + 16);
    assert_eq!(word(&memory, COORDINATOR + 224), DIRECTORY);
    assert_eq!(word(&memory, DIRECTORY), SECOND_ARENA);
    assert_eq!(
        h.run(
            "collect",
            "gc_old_arena",
            &[COORDINATOR, payload + 8],
            &mut memory
        ),
        [SECOND_ARENA]
    );
    assert_eq!(
        h.run("collect", "gc_old_arena", &[COORDINATOR, 17], &mut memory),
        [0]
    );
    assert_eq!(
        h.run(
            "pinning",
            "pin_payload",
            &[COORDINATOR, payload + 8],
            &mut memory
        ),
        [payload]
    );
    // 首 arena 的容器根 -> 新 arena 的容器 -> 首 arena 的资源，并形成环。
    put(&mut memory, ARENA + 16, payload);
    put(&mut memory, payload, ARENA + 48);
    put(&mut memory, payload + 8, ARENA + 16);
    put(&mut memory, ROOTS + 8, 1);
    put(&mut memory, ROOTS + 96, 3072);
    put(&mut memory, ROOTS + 104, 0);
    put(&mut memory, ROOTS + 112, ARENA + 16);
    // 只有首块含活对象，其余满块仅为扩容的前置账本，避免把空块纳入逐对象扫描。
    for block in 1..64 {
        let at = (meta + 55576 + block * 64 + 56) as usize;
        memory[at..at + 4].copy_from_slice(&6_u32.to_le_bytes());
    }
    h.run(
        "collect",
        "gc_collect_major",
        &[PROCESSOR, ROOTS, 1],
        &mut memory,
    );
    assert_eq!(word(&memory, CONTROL), 1);
    assert_eq!(word(&memory, meta + 24), 0b101);
    assert_eq!(word(&memory, COORDINATOR + 56), payload + 16);
    assert_eq!(
        h.run("collect", "gc_heap_live_bytes", &[PROCESSOR], &mut memory),
        [40]
    );
    put(&mut memory, ROOTS + 8, 0);
    h.run(
        "collect",
        "gc_collect_major",
        &[PROCESSOR, ROOTS, 1],
        &mut memory,
    );
    assert_eq!(word(&memory, CONTROL), 0);
    assert_eq!(word(&memory, SECOND_ARENA + 2097152 + 24), 0);
    assert_eq!(word(&memory, COORDINATOR + 56), 0);
    assert_eq!(
        h.run("collect", "gc_heap_live_bytes", &[PROCESSOR], &mut memory),
        [0]
    );
}
