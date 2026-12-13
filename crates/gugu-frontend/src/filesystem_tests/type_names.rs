use super::{
    CompileRequest, Compiler, TargetName,
    harness::{Harness, word},
};
use crate::backend::x64::{
    codegen::X64World,
    inst::{RelocKind, RelocTarget},
    mangle::mangle_symbol,
};
use crate::lir::body::Symbol;
use crate::runtime::entry::{Rt0Payload, rt0_params};
use std::mem::offset_of;

#[test]
fn runtime_type_names_resolve_to_the_image_type_section() {
    check_type_names(TargetName::X86_64Linux);
}

#[test]
fn windows_runtime_type_names_resolve_to_the_image_type_section() {
    check_type_names(TargetName::X86_64Windows);
}

#[test]
fn type_id_method_paths_resolve_names_early_and_numbers_after_freeze() {
    let output: Vec<_> =
        super::printing::output(include_str!("fixtures/type_id_receivers.gg"), &[])
            .into_iter()
            .flat_map(|(_, bytes)| bytes)
            .collect();
    assert_eq!(output, b"int:bool:string:3\ntrue:true:true\n");
}

#[test]
fn type_id_formatting_uses_canonical_names_in_values_and_aggregates() {
    let compiled = Compiler::shared().compile_full_for_test(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/type_id_format.gg"),
        TargetName::X86_64Linux,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    let (mut harness, mut memory) = type_section_harness(&compiled);
    harness.machine_hook = Some(super::printing::capture);
    harness.invoke("main.gg", "main", &[], &mut memory);
    assert_eq!(
        harness.calls,
        [
            "int|Point|byte\n",
            "Point:Point\n",
            "***int| Point |Point\n",
            "[int, Point, byte]|(int, Point)|Some(byte)\n",
        ]
        .into_iter()
        .map(|text| (1, text.bytes().map(u64::from).collect()))
        .collect::<Vec<_>>()
    );
}

fn check_type_names(target: TargetName) {
    let compiled = Compiler::shared().compile_full_for_test(CompileRequest::single_file(
        "main.gg",
        include_str!("fixtures/type_names.gg"),
        target,
    ));
    assert!(
        compiled.is_success(),
        "{:?}",
        compiled.diagnostics().items()
    );
    let section = compiled.image_plan().unwrap().gc_type_section();
    let plan = compiled.image_plan().unwrap();
    let world = compiled.x64_world().unwrap();
    if target == TargetName::X86_64Windows {
        let image = plan.windows_image();
        let offset =
            |rva| crate::backend::x64::pe_tests::file_offset(image, u32::try_from(rva).unwrap());
        // PE 入口先保存系统栈并安装控制台 handler，随后 LEA RAX 取得 rt0 参数块。
        let instruction = u64::from(plan.windows_entry_rva()) + 36;
        let at = offset(instruction);
        assert_eq!(&image[at..at + 3], &[0x48, 0x8d, 0x05]);
        let params = (instruction + 7).wrapping_add_signed(displacement(image, at + 3));
        // PE 参数块与 Rt0Payload 内的地址均是 RVA；入口在运行时另行提供加载基址。
        assert_type_relocations(world, image, section, params, offset);
    } else {
        let image = plan.linux_image();
        let entry = word(image, 24);
        let at = elf_file_offset(image, entry);
        assert_eq!(&image[at..at + 3], &[0x48, 0x8d, 0x1d]);
        let params = (entry + 7).wrapping_add_signed(displacement(image, at + 3));
        assert_type_relocations(world, image, section, params, |address| {
            elf_file_offset(image, address)
        });
    }
    let (mut harness, mut memory) = type_section_harness(&compiled);
    assert_eq!(harness.invoke("main.gg", "check", &[], &mut memory), [1]);
    assert!(compiled.x64_world().unwrap().type_symbols(&[]).is_err());
}

fn type_section_harness(compiled: &super::Compilation) -> (Harness<'_>, Vec<u8>) {
    let section = compiled.image_plan().unwrap().gc_type_section();
    let symbols = compiled.x64_world().unwrap().type_symbols(section).unwrap();
    let mut harness = Harness::new(compiled);
    let mut memory = vec![0; 262144 + section.len()];
    let base = harness.allocate(&mut memory, section.len()) as usize;
    memory[base..base + section.len()].copy_from_slice(section);
    for (symbol, offset) in [(Symbol::TypeRecords, 24), (Symbol::TypeNames, 64)] {
        let expected = u64::from_le_bytes(section[offset..offset + 8].try_into().unwrap());
        assert_eq!(symbols[&mangle_symbol(&symbol)], expected);
        harness.type_pools[usize::from(offset == 64)] = base as u64 + expected;
    }
    (harness, memory)
}

fn elf_file_offset(image: &[u8], address: u64) -> usize {
    let headers = word(image, 32);
    let size = u16::from_le_bytes(image[54..56].try_into().unwrap()) as u64;
    let count = u16::from_le_bytes(image[56..58].try_into().unwrap()) as u64;
    for index in 0..count {
        let at = headers + index * size;
        let kind = u32::from_le_bytes(image[at as usize..at as usize + 4].try_into().unwrap());
        let base = word(image, at + 16);
        if kind == 1 && (base..base + word(image, at + 32)).contains(&address) {
            return (word(image, at + 8) + address - base) as usize;
        }
    }
    panic!("ELF 地址 {address:#x} 不在已落盘的 LOAD 段内");
}

fn displacement(image: &[u8], at: usize) -> i64 {
    i64::from(i32::from_le_bytes(image[at..at + 4].try_into().unwrap()))
}

fn assert_type_relocations(
    world: &X64World,
    image: &[u8],
    types: &[u8],
    params: u64,
    file_offset: impl Fn(u64) -> usize,
) {
    let payload_slot = file_offset(params + rt0_params::PAYLOAD_VA as u64 * 8);
    let payload = file_offset(word(image, payload_slot as u64)) as u64;
    let fragments_base = word(
        image,
        payload + offset_of!(Rt0Payload, fragment_base) as u64,
    );
    let types_base = word(image, payload + offset_of!(Rt0Payload, gc_types) as u64);
    let types_at = file_offset(types_base);
    assert_eq!(&image[types_at..types_at + types.len()], types);

    // unwind 记录按代码地址排序，顺序与按符号名排序的 LIR 片段一致；机器 glue 只占地址间隙。
    let mut fragments: Vec<_> = world.fragments.iter().collect();
    fragments.sort_by_key(|fragment| &fragment.symbol);
    let unwind = &world.metadata.unwind_section;
    let records = word(unwind, 20);
    let mut seen = [false; 2];
    for (index, fragment) in fragments.into_iter().enumerate() {
        let function = fragments_base + word(unwind, records + index as u64 * 32);
        for relocation in &fragment.relocations {
            let (pool, header) = match relocation.target {
                RelocTarget::Lir(Symbol::TypeRecords) => (0, 24),
                RelocTarget::Lir(Symbol::TypeNames) => (1, 64),
                _ => continue,
            };
            assert_eq!(relocation.kind, RelocKind::PcRel32);
            let slot = function + u64::from(relocation.offset);
            let target = (slot + 4)
                .wrapping_add_signed(displacement(image, file_offset(slot)) - relocation.addend);
            assert_eq!(
                target,
                types_base + word(types, header),
                "类型池必须指向真实类型段"
            );
            seen[pool] = true;
        }
    }
    assert_eq!(seen, [true; 2], "两个类型池必须实际参与镜像重定位");
}
