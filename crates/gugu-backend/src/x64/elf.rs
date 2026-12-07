//! Linux ELF64 static PIE 与显式动态 FFI 镜像。
//!
//! 无动态导入时写出 `ET_DYN`、不带 `PT_INTERP`。运行时只消费
//! `R_X86_64_RELATIVE`：`bias = AT_PHDR - phdr_vaddr`，`*slot = bias + addend`。
//! PC 相对与 RVA 在写出前修完。需要自重定位的槽落在 `.data.rel.ro`，由 rt0
//! `mprotect` 成只读。

use crate::runtime::entry;

use super::codegen::{BlobRelocation, FragmentPayload, X64World};
use super::fast_key::{FastSymMap, HashMap32};
use super::inst::{RelocKind, RelocTarget};
use super::{fragments, mangle};
use foldhash::HashSet;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::mem::offset_of;

#[path = "elf_codec.rs"]
mod codec;
#[path = "elf_dynamic.rs"]
mod dynamic;

#[cfg(any(test, feature = "test-support"))]
pub use codec::{extract_archive, pack_archive, rt0_bytes};

pub(super) type SymbolMap<'a> = FastSymMap<Cow<'a, str>, u64>;

const PAGE: u64 = 4096;
/// 类型描述符记录的宿主 section；`Symbol::TypeDescriptor` 的地址由它派生。
const TYPE_SECTION_NAME: &str = ".gugu.types";
const GC_METADATA_NAME: &str = ".gugu.meta";
const ET_DYN: u16 = 3;
const EM_X86_64: u16 = 62;
const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const PT_INTERP: u32 = 3;
const PT_PHDR: u32 = 6;
const PT_GNU_RELRO: u32 = 0x6474_e552;
const PF_X: u32 = 1;
const PF_W: u32 = 2;
const PF_R: u32 = 4;
const PLT_LEN: u64 = 6;

/// Linux 引导处理器页模板（前 64 字节为 0，其余 0xff），进程只读共享免每轮 4 KiB 分配。
static PROCESSOR_BLOB: [u8; 4096] = {
    let mut buf = [0xff_u8; 4096];
    let mut i = 0;
    while i < 64 {
        buf[i] = 0;
        i += 1;
    }
    buf
};

enum ExtraCodeItem {
    Export(usize),
    Registered(usize),
}

/// 链接一个已编码片段世界（零拷贝借用路径，直接从 `X64World` 布局并单遍写入镜像）。Windows 调用方不要走这里。
pub fn link_world(
    world: &X64World,
    types: &[u8],
    meta: &[u8],
    native_link: &crate::NativeLink,
) -> Result<LinuxImage, String> {
    let (interpreter, kind) = if native_link.imports.is_empty() {
        (None, "static-pie")
    } else {
        let interp = native_link
            .interpreter
            .as_deref()
            .ok_or_else(|| "动态导入缺少解释器路径".to_owned())?;
        (Some(interp), "dynamic-pie")
    };
    let (type_records_off, type_names_off) = world.type_pool_offsets(types)?;

    let registered = fragments::registered_fragments_ref(world.target);
    let required_mask = world.fs_native_mask;
    let mut active_registered: Vec<(Cow<'static, str>, &fragments::FragmentBlob)> =
        Vec::with_capacity(registered.len());
    for blob in registered {
        if !super::fs_native::is_required(blob, required_mask) {
            continue;
        }
        let first = blob
            .entries
            .first()
            .ok_or_else(|| "登记片段缺少入口符号".to_owned())?;
        for reloc in &blob.relocations {
            if reloc.kind != RelocKind::PcRel32 {
                return Err(format!("登记片段 `{}` 只允许 PC 相对修补点", first.glue));
            }
        }
        let name = match blob.domain {
            fragments::FragmentDomain::Runtime => Cow::Borrowed(mangle::runtime_cached(first.glue)),
            fragments::FragmentDomain::Glue => Cow::Owned(blob.domain.mangle(first.glue)),
        };
        active_registered.push((name, blob));
    }

    let export_sym_names: Vec<String> = world
        .native_exports
        .iter()
        .map(|export| format!("~gugu_export_{}", export.name))
        .collect();
    let has_dynamic = !native_link.imports.is_empty() || !world.native_exports.is_empty();

    let mut readonly: Vec<(Cow<'_, str>, Cow<'_, [u8]>)> =
        Vec::with_capacity(12 + world.constants.len());
    if let Some(interp) = interpreter {
        let mut path = Vec::with_capacity(interp.len() + 1);
        path.extend_from_slice(interp.as_bytes());
        path.push(0);
        readonly.push((Cow::Borrowed(".interp"), Cow::Owned(path)));
    }
    for (name, bytes) in [
        (
            &world.metadata.stackmap_name,
            world.metadata.stackmap_section.as_slice(),
        ),
        (
            &world.metadata.unwind_name,
            world.metadata.unwind_section.as_slice(),
        ),
        (
            &world.metadata.source_name,
            world.metadata.source_section.as_slice(),
        ),
    ] {
        if !bytes.is_empty() || name.starts_with(".gugu") {
            readonly.push((Cow::Borrowed(name.as_str()), Cow::Borrowed(bytes)));
        }
    }
    readonly.push((Cow::Borrowed(TYPE_SECTION_NAME), Cow::Borrowed(types)));
    readonly.push((Cow::Borrowed(GC_METADATA_NAME), Cow::Borrowed(meta)));
    let const_ro_start = readonly.len();
    for (name, bytes) in &world.constants {
        readonly.push((
            Cow::Borrowed(name.as_str()),
            Cow::Borrowed(bytes.as_slice()),
        ));
    }
    readonly.push((
        Cow::Borrowed("__gugu_processor"),
        Cow::Borrowed(&PROCESSOR_BLOB[..]),
    ));
    if has_dynamic {
        let world_exports: Vec<(&str, usize)> = world
            .native_exports
            .iter()
            .map(|export| (export.name.as_str(), export.bytes.len()))
            .collect();
        for blob in dynamic::blobs_from(&native_link.imports, &world_exports)? {
            readonly.push((Cow::Owned(blob.name), Cow::Owned(blob.bytes)));
        }
    }

    let phnum: u16 = 5 + u16::from(interpreter.is_some()) + u16::from(has_dynamic);
    let header_end = 64 + u64::from(phnum) * 56;
    let imports = &native_link.imports;
    let has_env = imports
        .iter()
        .any(|import| import.name == "environ" && import.kind == crate::NativeImportKind::Data);

    // O(N) 布局：直接将已排序的 `world.sorted_fragment_order` 与少量 export/登记片段二路归并。
    // 普通函数实例走 `defined_instances`、静态块走 `global_vas`、常量/vtable 走 `const_vas`，
    // `defined` 仅保留 ~60 个非实例/运行期符号，消除上千次 `HashMap<Cow<str>, u64>` 插入与哈希。
    let text_off = align_up(header_end, 16)?;
    let mut cursor = text_off;
    let estimated_named = world.native_exports.len() + active_registered.len() + imports.len() + 96;
    let mut defined: SymbolMap<'_> =
        SymbolMap::with_capacity_and_hasher(estimated_named, Default::default());
    let mut defined_instances: HashMap32<u64> =
        HashMap32::with_capacity_and_hasher(world.fragments.len(), Default::default());

    cursor = place(
        &mut defined,
        Cow::Borrowed("_start"),
        cursor,
        rt0_code_len(has_env),
    )?;
    cursor = place(
        &mut defined,
        Cow::Borrowed("__gugu_rt0_params"),
        cursor,
        entry::rt0_params::BYTES,
    )?;
    cursor = place(&mut defined, Cow::Borrowed("__gugu_cold_trap"), cursor, 2)?;
    cursor = place(
        &mut defined,
        Cow::Borrowed("__gugu_syscall_write"),
        cursor,
        8,
    )?;
    cursor = place(
        &mut defined,
        Cow::Borrowed("__gugu_syscall_mmap"),
        cursor,
        8,
    )?;
    cursor = place(&mut defined, Cow::Borrowed("__gugu_stub_ret"), cursor, 1)?;
    cursor = place(&mut defined, Cow::Borrowed("__gugu_stub_exit"), cursor, 8)?;
    for (index, import) in imports.iter().enumerate() {
        if import.kind != crate::NativeImportKind::Function {
            continue;
        }
        let va = cursor;
        cursor = place(&mut defined, Cow::Owned(plt_name(index)), cursor, PLT_LEN)?;
        defined
            .entry(Cow::Borrowed(import.name.as_str()))
            .or_insert(va);
    }

    let mut text_end = cursor;
    cursor = align_up(cursor, 16)?;
    let fragment_base = cursor;

    let mut extras: Vec<(&str, ExtraCodeItem)> =
        Vec::with_capacity(export_sym_names.len() + active_registered.len());
    for (idx, name) in export_sym_names.iter().enumerate() {
        extras.push((name.as_str(), ExtraCodeItem::Export(idx)));
    }
    for (idx, (name, _)) in active_registered.iter().enumerate() {
        extras.push((name.as_ref(), ExtraCodeItem::Registered(idx)));
    }
    extras.sort_unstable_by(|left, right| left.0.cmp(right.0));

    enum TextLayoutItem {
        Fragment(u32, u64),
        Export(u32, u64),
        Registered(u32, u64),
    }

    let frag_order = &world.sorted_fragment_order;
    let mut text_order: Vec<TextLayoutItem> = Vec::with_capacity(frag_order.len() + extras.len());
    let mut rva_cursor = 0_u64;
    let mut fi = 0_usize;
    let mut ei = 0_usize;
    let mut prev_sym: Option<&str> = None;
    while fi < frag_order.len() || ei < extras.len() {
        let take_frag = if fi < frag_order.len() && ei < extras.len() {
            world.fragments[frag_order[fi] as usize].symbol.as_str() <= extras[ei].0
        } else {
            fi < frag_order.len()
        };
        rva_cursor = align_up(rva_cursor, 16)?;
        let va = fragment_base + rva_cursor;
        if take_frag {
            let frag_idx = frag_order[fi] as usize;
            fi += 1;
            let fragment = &world.fragments[frag_idx];
            let sym = fragment.symbol.as_str();
            if prev_sym == Some(sym) {
                return Err(format!("符号 {sym} 重复定义"));
            }
            prev_sym = Some(sym);
            if defined_instances.insert(fragment.instance, va).is_some() {
                return Err(format!(
                    "符号 {} 重复定义",
                    mangle::mangle_instance(&fragment.instance)
                ));
            }
            if !world.fragment_facts[frag_idx].is_instance_symbol
                && defined.insert(Cow::Borrowed(sym), va).is_some()
            {
                return Err(format!("符号 {sym} 重复定义"));
            }
            text_order.push(TextLayoutItem::Fragment(frag_idx as u32, va));
            rva_cursor = rva_cursor.saturating_add((fragment.bytes.len() as u64).max(1));
        } else {
            let (name, item) = &extras[ei];
            ei += 1;
            if prev_sym == Some(*name) {
                return Err(format!("符号 {name} 重复定义"));
            }
            prev_sym = Some(*name);
            match *item {
                ExtraCodeItem::Export(idx) => {
                    let export = &world.native_exports[idx];
                    if defined.insert(Cow::Borrowed(*name), va).is_some() {
                        return Err(format!("符号 {name} 重复定义"));
                    }
                    if defined
                        .insert(Cow::Borrowed(export.name.as_str()), va)
                        .is_some()
                    {
                        return Err(format!("符号 {} 重复定义", export.name));
                    }
                    text_order.push(TextLayoutItem::Export(idx as u32, va));
                    rva_cursor = rva_cursor.saturating_add((export.bytes.len() as u64).max(1));
                }
                ExtraCodeItem::Registered(idx) => {
                    let (_, blob) = active_registered[idx];
                    if defined.insert(Cow::Borrowed(*name), va).is_some() {
                        return Err(format!("符号 {name} 重复定义"));
                    }
                    for entry in &blob.entries[1..] {
                        let alias = match blob.domain {
                            fragments::FragmentDomain::Runtime => {
                                Cow::Borrowed(mangle::runtime_cached(entry.glue))
                            }
                            fragments::FragmentDomain::Glue => {
                                Cow::Owned(blob.domain.mangle(entry.glue))
                            }
                        };
                        if defined.contains_key(alias.as_ref()) {
                            return Err(format!("符号 {alias} 重复定义"));
                        }
                        defined.insert(alias, va + u64::from(entry.offset));
                    }
                    text_order.push(TextLayoutItem::Registered(idx as u32, va));
                    rva_cursor = rva_cursor.saturating_add((blob.bytes.len() as u64).max(1));
                }
            }
        }
    }
    if !text_order.is_empty() {
        text_end = fragment_base + rva_cursor;
    }
    cursor = fragment_base + rva_cursor;

    let ro_va = align_up(cursor, PAGE)?;
    let mut ro_cursor = ro_va;
    let mut ro_vas = Vec::with_capacity(readonly.len());
    let const_ro_end = const_ro_start + world.constants.len();
    for (idx, (name, bytes)) in readonly.iter().enumerate() {
        ro_cursor = align_up(ro_cursor, 16)?;
        if !(const_ro_start..const_ro_end).contains(&idx) {
            defined.insert(Cow::Borrowed(name.as_ref()), ro_cursor);
        }
        ro_vas.push(ro_cursor);
        ro_cursor = ro_cursor.saturating_add(bytes.len() as u64);
    }
    let ro_end = ro_cursor;
    let const_vas = &ro_vas[const_ro_start..const_ro_end];

    let rw_va = align_up(ro_cursor, PAGE)?;
    defined.insert(Cow::Borrowed("__gugu_stack_limit"), rw_va);
    for (index, import) in imports.iter().enumerate() {
        let got = rw_va + 128 + u64::try_from(index).map_err(|_| "GOT 下标溢出")? * 8;
        defined.insert(Cow::Owned(format!("__gugu_got_{}", import.name)), got);
    }
    let reloc_va = align_up(rw_va + 128 + imports.len() as u64 * 8, 16)?;
    let expected_reloc_count = world
        .fragment_abs64_relocs
        .checked_add(PAYLOAD_RELOCS as u64 + 2)
        .ok_or_else(|| "重定位条数溢出".to_owned())?;
    let mut reserved = align_up(reloc_va + expected_reloc_count * 16, PAGE)?;
    let initial_slot_va = reserved;
    defined.insert(Cow::Borrowed("__gugu_initial_slot"), initial_slot_va);
    reserved = align_up(reserved + SLOT_BYTES, 64)?;
    let runtime_state_va = reserved;
    defined.insert(Cow::Borrowed("__gugu_runtime_state"), runtime_state_va);
    defined.insert(
        Cow::Borrowed("__gugu_callback_control"),
        runtime_state_va + entry::state::CALLBACK,
    );
    defined.insert(
        Cow::Borrowed(mangle::runtime_cached("morestack_mailbox")),
        runtime_state_va,
    );
    reserved = align_up(reserved + STATE_BYTES, 8)?;
    let rt0_payload_va = reserved;
    defined.insert(Cow::Borrowed("__gugu_rt0_payload"), rt0_payload_va);
    reserved = align_up(reserved + entry::Rt0Payload::bytes(), 16)?;
    let cage_control_va = reserved;
    defined.insert(Cow::Borrowed("__gugu_cage_control"), cage_control_va);
    let cage_control_end =
        cage_control_va + u64::from(crate::runtime::cage_control::CageControlRecord::byte_len());
    reserved = cage_control_end;
    defined.insert(Cow::Borrowed("__gugu_signal_mailbox"), reserved);
    reserved += 16;

    let mut rw_end = (rt0_payload_va + entry::Rt0Payload::bytes()).max(cage_control_end);
    let mut global_vas = Vec::with_capacity(world.globals.len());
    for (name, bytes) in &world.globals {
        if defined.contains_key(name.as_str()) {
            return Err(format!("静态块 {name} 与已有符号重名"));
        }
        reserved = align_up(reserved, 16)?;
        global_vas.push(reserved);
        rw_end = rw_end.max(reserved.saturating_add(*bytes));
        reserved = reserved
            .checked_add(*bytes)
            .ok_or_else(|| "静态块地址溢出".to_owned())?;
    }
    defined.insert(Cow::Borrowed("__gugu_fragments_base"), fragment_base);

    let entry_va = defined_instances
        .get(&world.entry_instance)
        .copied()
        .or_else(|| defined.get(world.entry_symbol.as_str()).copied())
        .ok_or_else(|| format!("入口符号 {} 不存在", world.entry_symbol))?;
    let start = defined["_start"];
    let rw_end = align_up(rw_end, PAGE)?;
    let relro_end = reloc_va + expected_reloc_count * 16;
    let _ = text_off;

    // 顺序单写构建 ELF 镜像：先按严格单调 VA 写出代码段与只读段（仅对对齐间隙清零），
    // 最后仅清零 RW/BSS 尾段，避免对 ~900 KiB 即将被覆盖的内容先 `memset(0)` 再拷贝。
    let mut file = Vec::with_capacity(rw_end as usize);
    file.resize(fragment_base as usize, 0);
    write_ehdr(&mut file, start, phnum)?;
    let interp_span = interpreter.and_then(|path| {
        defined
            .get(".interp")
            .map(|va| (*va, path.len() as u64 + 1))
    });
    let dynamic_span = defined.get(".dynamic").map(|&va| {
        let len = readonly
            .iter()
            .find(|(name, _)| name.as_ref() == ".dynamic")
            .map(|(_, bytes)| bytes.len() as u64)
            .unwrap_or(0);
        (va, len)
    });
    write_phdrs(
        &mut file,
        phnum,
        text_end,
        ro_va,
        ro_end,
        rw_va,
        rw_end,
        interp_span,
        dynamic_span,
    )?;

    // 写入 rt0、桩函数与 PLT。
    let start_at = start as usize;
    let rt0_code = codec::rt0_bytes(
        i32::try_from(defined["__gugu_rt0_params"] - start - 7).unwrap_or(0),
        has_env,
    );
    file[start_at..start_at + rt0_code.len()].copy_from_slice(&rt0_code);
    let cold_trap_va = defined["__gugu_cold_trap"];
    let stub_exit_va = defined["__gugu_stub_exit"];
    put_bytes(&mut file, cold_trap_va, &[0x0f, 0x0b])?;
    put_bytes(
        &mut file,
        defined["__gugu_syscall_write"],
        &[0xb8, 1, 0, 0, 0, 0x0f, 0x05, 0xc3],
    )?;
    put_bytes(
        &mut file,
        defined["__gugu_syscall_mmap"],
        &[0xb8, 9, 0, 0, 0, 0x0f, 0x05, 0xc3],
    )?;
    put_bytes(&mut file, defined["__gugu_stub_ret"], &[0xc3])?;
    put_bytes(
        &mut file,
        stub_exit_va,
        &[0xb8, 60, 0, 0, 0, 0x0f, 0x05, 0xc3],
    )?;
    write_plt_from(&mut file, imports, &defined)?;

    // 按严格单调 VA 顺序单遍追加代码字节并就地解析修补全部重定位。
    let type_section_va = defined[TYPE_SECTION_NAME];
    let type_records_va = type_records_off.map(|off| type_section_va + off);
    let type_names_va = type_names_off.map(|off| type_section_va + off);
    let type_descriptor_vas: Option<HashMap32<u64>> = if world.type_descriptor_keys.len() > 8 {
        let mut map = HashMap32::with_capacity_and_hasher(
            world.type_descriptor_keys.len(),
            Default::default(),
        );
        for (&key, &(_, off)) in world
            .type_descriptor_keys
            .iter()
            .zip(&world.type_descriptors)
        {
            map.insert(key, type_section_va + off);
        }
        Some(map)
    } else {
        None
    };
    let global_va_map: Option<HashMap32<u64>> = if world.global_keys.len() > 8 {
        let mut map =
            HashMap32::with_capacity_and_hasher(world.global_keys.len(), Default::default());
        for (&key, &va) in world.global_keys.iter().zip(&global_vas) {
            map.insert(key, va);
        }
        Some(map)
    } else {
        None
    };
    let mut relocs = Vec::with_capacity(expected_reloc_count as usize);
    let mut scratch = String::with_capacity(96);

    let ctx = WorldResolveCtx {
        world,
        defined: &defined,
        defined_instances: &defined_instances,
        type_descriptor_vas: type_descriptor_vas.as_ref(),
        global_va_map: global_va_map.as_ref(),
        const_vas,
        global_vas: &global_vas,
        cold_trap_va,
        cage_control_va,
        stub_exit_va,
        type_section_va,
        type_records_va,
        type_names_va,
    };

    for item in text_order {
        match item {
            TextLayoutItem::Fragment(frag_idx, va) => {
                let frag_idx = frag_idx as usize;
                let fragment = &world.fragments[frag_idx];
                file.resize(va as usize, 0);
                file.extend_from_slice(&fragment.bytes);
                patch_world_code_in_place(
                    &mut file[va as usize..va as usize + fragment.bytes.len()],
                    va,
                    fragment.symbol.as_str(),
                    &fragment.relocations,
                    false,
                    world.data_rewrite(frag_idx),
                    &ctx,
                    &mut scratch,
                    &mut relocs,
                )?;
            }
            TextLayoutItem::Export(exp_idx, va) => {
                let exp_idx = exp_idx as usize;
                let export = &world.native_exports[exp_idx];
                file.resize(va as usize, 0);
                file.extend_from_slice(&export.bytes);
                patch_world_code_in_place(
                    &mut file[va as usize..va as usize + export.bytes.len()],
                    va,
                    export_sym_names[exp_idx].as_str(),
                    &export.relocations,
                    true,
                    &[],
                    &ctx,
                    &mut scratch,
                    &mut relocs,
                )?;
            }
            TextLayoutItem::Registered(reg_idx, va) => {
                let (ref name, blob) = active_registered[reg_idx as usize];
                file.resize(va as usize, 0);
                file.extend_from_slice(&blob.bytes);
                patch_world_code_in_place(
                    &mut file[va as usize..va as usize + blob.bytes.len()],
                    va,
                    name.as_ref(),
                    &blob.relocations,
                    true,
                    &[],
                    &ctx,
                    &mut scratch,
                    &mut relocs,
                )?;
            }
        }
    }

    // 启动载荷中的自重定位条目。
    let main_return_va = resolve_world_named(
        mangle::runtime_cached("main_return"),
        &defined,
        world.glues(),
        stub_exit_va,
    )?;
    let stackmap_va = defined[".gugu.stackmap"];
    let unwind_va = defined[".eh_frame"];
    let meta_va = defined[GC_METADATA_NAME];
    relocs.push((
        rt0_payload_va
            + u64::try_from(offset_of!(entry::Rt0Payload, main_entry)).expect("字段偏移"),
        entry_va,
    ));
    relocs.push((
        rt0_payload_va
            + u64::try_from(offset_of!(entry::Rt0Payload, initial_slot)).expect("字段偏移"),
        initial_slot_va,
    ));
    relocs.push((
        rt0_payload_va
            + u64::try_from(offset_of!(entry::Rt0Payload, runtime_state)).expect("字段偏移"),
        runtime_state_va,
    ));
    relocs.push((
        rt0_payload_va
            + u64::try_from(offset_of!(entry::Rt0Payload, main_return)).expect("字段偏移"),
        main_return_va,
    ));
    relocs.push((
        rt0_payload_va + u64::try_from(offset_of!(entry::Rt0Payload, stackmap)).expect("字段偏移"),
        stackmap_va,
    ));
    relocs.push((
        rt0_payload_va
            + u64::try_from(offset_of!(entry::Rt0Payload, fragment_base)).expect("字段偏移"),
        fragment_base,
    ));
    relocs.push((
        rt0_payload_va + u64::try_from(offset_of!(entry::Rt0Payload, unwind)).expect("字段偏移"),
        unwind_va,
    ));
    relocs.push((
        rt0_payload_va + u64::try_from(offset_of!(entry::Rt0Payload, gc_types)).expect("字段偏移"),
        type_section_va,
    ));
    relocs.push((
        rt0_payload_va + u64::try_from(offset_of!(entry::Rt0Payload, gc_meta)).expect("字段偏移"),
        meta_va,
    ));
    relocs.sort_by_key(|item| item.0);
    if relocs.len() as u64 != expected_reloc_count {
        return Err("相对重定位计数与布局预估不一致".to_owned());
    }

    // 顺序追加只读段，随后一次补齐 RW/BSS 尾段零字节。
    for ((_, bytes), &va) in readonly.iter().zip(&ro_vas) {
        file.resize(va as usize, 0);
        file.extend_from_slice(bytes);
    }
    file.resize(rw_end as usize, 0);

    apply_world_blob_relocations(
        &mut file,
        world,
        &readonly,
        &ro_vas,
        const_ro_start,
        &defined,
        &defined_instances,
        const_vas,
        &global_vas,
    )?;
    if has_dynamic {
        let export_refs: Vec<&str> = export_sym_names.iter().map(String::as_str).collect();
        dynamic::patch_from(&mut file, &defined, imports, &export_refs)?;
    }

    // 写入 RELRO、启动载荷、cage 控制页与 rt0 参数块。
    write_relro_from(&mut file, rw_va, imports.len(), reloc_va, &relocs)?;
    let payload_at = usize::try_from(rt0_payload_va).map_err(|_| "载荷地址超出宿主".to_owned())?;
    let find_ro_len = |target: &str| -> Result<u64, String> {
        let bytes = readonly
            .iter()
            .find(|(name, _)| name.as_ref() == target)
            .ok_or_else(|| format!("启动载荷缺少 {target} 节"))?
            .1
            .as_ref();
        u64::try_from(bytes.len()).map_err(|_| format!("{target} 节长度溢出"))
    };
    let payload_fields = [
        (
            offset_of!(entry::Rt0Payload, revision),
            entry::Rt0Payload::REVISION,
        ),
        (offset_of!(entry::Rt0Payload, main_entry), entry_va),
        (offset_of!(entry::Rt0Payload, initial_slot), initial_slot_va),
        (
            offset_of!(entry::Rt0Payload, runtime_state),
            runtime_state_va,
        ),
        (offset_of!(entry::Rt0Payload, main_return), main_return_va),
        (offset_of!(entry::Rt0Payload, stackmap), stackmap_va),
        (offset_of!(entry::Rt0Payload, fragment_base), fragment_base),
        (
            offset_of!(entry::Rt0Payload, stackmap_len),
            find_ro_len(".gugu.stackmap")?,
        ),
        (offset_of!(entry::Rt0Payload, unwind), unwind_va),
        (
            offset_of!(entry::Rt0Payload, unwind_len),
            find_ro_len(".eh_frame")?,
        ),
        (offset_of!(entry::Rt0Payload, gc_types), type_section_va),
        (
            offset_of!(entry::Rt0Payload, gc_types_len),
            u64::try_from(types.len()).map_err(|_| "类型节长度溢出".to_owned())?,
        ),
        (offset_of!(entry::Rt0Payload, gc_meta), meta_va),
        (
            offset_of!(entry::Rt0Payload, gc_meta_len),
            u64::try_from(meta.len()).map_err(|_| "GC metadata 节长度溢出".to_owned())?,
        ),
    ];
    for (offset, value) in payload_fields {
        put_u64(&mut file, payload_at + offset, value)?;
    }
    let cage = crate::runtime::cage_control::CageControlRecord::boot_bytes(world.cage_bytes);
    let cage_at = cage_control_va as usize;
    file[cage_at..cage_at + cage.len()].copy_from_slice(&cage);

    {
        use entry::rt0_params;
        let params = defined["__gugu_rt0_params"] as usize;
        let rt0_start_name = mangle::runtime_cached("rt0_start");
        let rt0_start_va = defined
            .get(rt0_start_name)
            .copied()
            .filter(|_| world.glues().is_bound_symbol(rt0_start_name))
            .unwrap_or(0);
        let mut words = [0_u64; rt0_params::WORDS];
        words[rt0_params::BIAS_BASELINE] = 64;
        words[rt0_params::RELOC_TABLE] = reloc_va;
        words[rt0_params::RELOC_COUNT] = relocs.len() as u64;
        words[rt0_params::PROTECT_VA] = rw_va;
        words[rt0_params::PROTECT_LEN] = relro_end - rw_va;
        words[rt0_params::ENTRY] = entry_va;
        words[rt0_params::BOOT_R14] = initial_slot_va;
        words[rt0_params::PROCESSOR] = defined["__gugu_processor"];
        words[rt0_params::RT0_START] = rt0_start_va;
        words[rt0_params::PAYLOAD_VA] = rt0_payload_va;
        words[rt0_params::PAYLOAD_LEN] = entry::Rt0Payload::bytes();
        words[rt0_params::INITIAL_SLOT] = initial_slot_va;
        words[rt0_params::RUNTIME_STATE] = runtime_state_va;
        words[rt0_params::COROUTINE_ENTER] = resolve_world_named(
            mangle::runtime_cached("coroutine_enter"),
            &defined,
            world.glues(),
            stub_exit_va,
        )?;
        if has_env {
            words[14] = defined["__gugu_got_environ"];
        }
        for (index, word) in words.iter().enumerate() {
            put_u64(&mut file, params + index * 8, *word)?;
        }
    }
    reject_writable_executable(false, true)?;

    let mut out = LinuxImage {
        bytes: file,
        kind: kind.to_owned(),
        entry: start,
        reloc_count: u32::try_from(relocs.len()).unwrap_or(u32::MAX),
        reloc_vaddr: reloc_va,
        load_count: 3,
        interpreter: interpreter.map(str::to_owned).unwrap_or_default(),
        fingerprint: [0; 32],
    };
    out.fingerprint = fingerprint(&out.bytes);
    confirm_bias_zero(&out.bytes, out.reloc_vaddr, out.reloc_count)?;
    Ok(out)
}

struct WorldResolveCtx<'a> {
    world: &'a X64World,
    defined: &'a SymbolMap<'a>,
    defined_instances: &'a HashMap32<u64>,
    type_descriptor_vas: Option<&'a HashMap32<u64>>,
    global_va_map: Option<&'a HashMap32<u64>>,
    const_vas: &'a [u64],
    global_vas: &'a [u64],
    cold_trap_va: u64,
    cage_control_va: u64,
    stub_exit_va: u64,
    type_section_va: u64,
    type_records_va: Option<u64>,
    type_names_va: Option<u64>,
}

#[inline]
fn resolve_world_named(
    name: &str,
    defined: &SymbolMap<'_>,
    glues: &super::glue::RuntimeGlueBindings,
    stub_exit_va: u64,
) -> Result<u64, String> {
    if let Some(&va) = defined.get(name) {
        return Ok(va);
    }
    if glues.is_bound_symbol(name) {
        return Err(format!("runtime glue {name} 绑定在镜像内没有定义"));
    }
    Ok(stub_exit_va)
}

#[inline]
fn resolve_world_target<'a>(
    target: &'a RelocTarget,
    data_rewrite: &[u32],
    ctx: &WorldResolveCtx<'_>,
    scratch: &mut String,
    last_ext: &mut Option<(&'a str, u64)>,
) -> Result<u64, String> {
    use crate::lir::body::Symbol;
    match target {
        RelocTarget::Cold(_) => Ok(ctx.cold_trap_va),
        RelocTarget::CageControl => Ok(ctx.cage_control_va),
        RelocTarget::Lir(symbol) => match symbol {
            Symbol::Instance(key) => {
                if let Some(&va) = ctx.defined_instances.get(key) {
                    return Ok(va);
                }
                resolve_world_named(
                    mangle::mangle_symbol_into(symbol, scratch),
                    ctx.defined,
                    ctx.world.glues(),
                    ctx.stub_exit_va,
                )
            }
            Symbol::FunctionAdapter {
                target,
                has_environment,
            } => {
                let key = crate::lir::function_adapter::key(target, *has_environment);
                if let Some(&va) = ctx.defined_instances.get(&key) {
                    return Ok(va);
                }
                resolve_world_named(
                    mangle::mangle_symbol_into(symbol, scratch),
                    ctx.defined,
                    ctx.world.glues(),
                    ctx.stub_exit_va,
                )
            }
            Symbol::Data(local) => {
                let global = super::codegen::remap_data(data_rewrite, *local);
                if let Some(&pos) = ctx.world.const_blob_index.get(global as usize) {
                    return Ok(ctx.const_vas[pos as usize]);
                }
                let name = mangle::const_symbol(global);
                resolve_world_named(&name, ctx.defined, ctx.world.glues(), ctx.stub_exit_va)
            }
            Symbol::External { name, .. } => {
                let name = name.as_str();
                if let Some((prev, va)) = *last_ext
                    && prev == name
                {
                    return Ok(va);
                }
                let va =
                    resolve_world_named(name, ctx.defined, ctx.world.glues(), ctx.stub_exit_va)?;
                *last_ext = Some((name, va));
                Ok(va)
            }
            Symbol::TypeDescriptor(key) => {
                if let Some(map) = ctx.type_descriptor_vas {
                    if let Some(&va) = map.get(key) {
                        return Ok(va);
                    }
                } else if let Some(offset) = ctx.world.type_descriptor_offset(key) {
                    return Ok(ctx.type_section_va + offset);
                }
                resolve_world_named(
                    mangle::mangle_symbol_into(symbol, scratch),
                    ctx.defined,
                    ctx.world.glues(),
                    ctx.stub_exit_va,
                )
            }
            Symbol::TypeRecords => match ctx.type_records_va {
                Some(va) => Ok(va),
                None => resolve_world_named(
                    mangle::type_records_symbol(),
                    ctx.defined,
                    ctx.world.glues(),
                    ctx.stub_exit_va,
                ),
            },
            Symbol::TypeNames => match ctx.type_names_va {
                Some(va) => Ok(va),
                None => resolve_world_named(
                    mangle::type_names_symbol(),
                    ctx.defined,
                    ctx.world.glues(),
                    ctx.stub_exit_va,
                ),
            },
            Symbol::Global { key, .. } => {
                if let Some(map) = ctx.global_va_map {
                    if let Some(&va) = map.get(key) {
                        return Ok(va);
                    }
                } else if let Some(pos) = ctx.world.global_index(key) {
                    return Ok(ctx.global_vas[pos]);
                }
                resolve_world_named(
                    mangle::mangle_symbol_into(symbol, scratch),
                    ctx.defined,
                    ctx.world.glues(),
                    ctx.stub_exit_va,
                )
            }
            Symbol::Vtable {
                interface,
                concrete,
            } => {
                if let Some(pos) = ctx.world.vtable_const_index(interface, concrete) {
                    return Ok(ctx.const_vas[pos]);
                }
                resolve_world_named(
                    mangle::mangle_symbol_into(symbol, scratch),
                    ctx.defined,
                    ctx.world.glues(),
                    ctx.stub_exit_va,
                )
            }
        },
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "就地修补代码重定位需要片段切片、起始虚拟地址、解析上下文与复写缓冲"
)]
fn patch_world_code_in_place(
    code: &mut [u8],
    va: u64,
    name: &str,
    relocations: &[super::inst::Relocation],
    force_pc_rel32: bool,
    data_rewrite: &[u32],
    ctx: &WorldResolveCtx<'_>,
    scratch: &mut String,
    abs_relocs: &mut Vec<(u64, u64)>,
) -> Result<(), String> {
    let mut prev_offset: Option<u32> = None;
    let mut extra_seen: Option<HashSet<u32>> = None;
    let mut last_ext: Option<(&str, u64)> = None;
    for (idx, reloc) in relocations.iter().enumerate() {
        let offset = reloc.offset;
        if let Some(ref mut seen) = extra_seen {
            if !seen.insert(offset) {
                let slot = va + u64::from(offset);
                return Err(format!("重定位槽 {slot:#x} 重复"));
            }
        } else if let Some(prev) = prev_offset {
            if offset == prev {
                let slot = va + u64::from(offset);
                return Err(format!("重定位槽 {slot:#x} 重复"));
            }
            if offset < prev {
                let mut seen =
                    HashSet::with_capacity_and_hasher(relocations.len(), Default::default());
                for earlier in &relocations[..idx] {
                    seen.insert(earlier.offset);
                }
                if !seen.insert(offset) {
                    let slot = va + u64::from(offset);
                    return Err(format!("重定位槽 {slot:#x} 重复"));
                }
                extra_seen = Some(seen);
            }
        }
        prev_offset = Some(offset);

        let kind = if force_pc_rel32 {
            RelocKind::PcRel32
        } else {
            reloc.kind
        };
        let width = match kind {
            RelocKind::PcRel32 | RelocKind::Rva32 => 4,
            RelocKind::Abs64 => 8,
        };
        let at = offset as usize;
        if at + width > code.len() {
            return Err(format!("重定位超出符号 {name}"));
        }
        let target =
            resolve_world_target(&reloc.target, data_rewrite, ctx, scratch, &mut last_ext)?;
        let slot_va = va + u64::from(offset);
        match kind {
            RelocKind::PcRel32 => {
                let disp = pc_rel32(slot_va, target, reloc.addend)?;
                code[at..at + 4].copy_from_slice(&disp.to_le_bytes());
            }
            RelocKind::Abs64 => {
                let addend_i64 = i64::try_from(target)
                    .unwrap_or(0)
                    .saturating_add(reloc.addend);
                code[at..at + 8].copy_from_slice(&addend_i64.to_le_bytes());
                abs_relocs.push((slot_va, u64::try_from(addend_i64).unwrap_or(0)));
            }
            RelocKind::Rva32 => {
                let value = u32::try_from(target).map_err(|_| "RVA 超出 u32".to_owned())?;
                code[at..at + 4].copy_from_slice(&value.to_le_bytes());
            }
        }
    }
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "精简符号表下的 blob 重定位回填需结合常量、实例与静态块直查表"
)]
fn apply_world_blob_relocations(
    file: &mut [u8],
    world: &X64World,
    readonly: &[(Cow<'_, str>, Cow<'_, [u8]>)],
    ro_vas: &[u64],
    const_ro_start: usize,
    defined: &SymbolMap<'_>,
    defined_instances: &HashMap32<u64>,
    const_vas: &[u64],
    global_vas: &[u64],
) -> Result<(), String> {
    if world.blob_relocations.is_empty() {
        return Ok(());
    }
    let mut last_blob: Option<(&str, usize, u64)> = None;
    for relocation in &world.blob_relocations {
        if !relocation.offset.is_multiple_of(8) {
            return Err("blob 重定位偏移未对齐到 8 字节".to_owned());
        }
        let (blob_len, blob_va) = match last_blob {
            Some((name, len, va)) if name == relocation.blob => (len, va),
            _ => {
                let found = if let Ok(pos) = world
                    .constants
                    .binary_search_by(|(n, _)| n.as_str().cmp(relocation.blob.as_str()))
                {
                    let ro_idx = const_ro_start + pos;
                    Some((
                        readonly[ro_idx].0.as_ref(),
                        world.constants[pos].1.len(),
                        const_vas[pos],
                    ))
                } else {
                    readonly
                        .iter()
                        .zip(ro_vas)
                        .find(|((name, _), _)| name.as_ref() == relocation.blob)
                        .map(|((name, bytes), &va)| (name.as_ref(), bytes.len(), va))
                };
                let (name, len, va) =
                    found.ok_or_else(|| format!("blob 重定位缺少 {} 段", relocation.blob))?;
                last_blob = Some((name, len, va));
                (len, va)
            }
        };
        let at = usize::try_from(relocation.offset).map_err(|_| "blob 偏移超出宿主")?;
        if at.checked_add(8).is_none_or(|end| end > blob_len) {
            return Err("blob 重定位偏移越过 blob".to_owned());
        }
        let sym = relocation.symbol.as_str();
        let address = defined
            .get(sym)
            .copied()
            .or_else(|| {
                sym.strip_prefix("__gugu_fn_")
                    .and_then(mangle::decode_hex_32)
                    .and_then(|key| defined_instances.get(&key).copied())
            })
            .or_else(|| {
                sym.strip_prefix("__gugu_static_")
                    .and_then(mangle::decode_hex_32)
                    .and_then(|key| world.global_index(&key).map(|pos| global_vas[pos]))
            })
            .or_else(|| {
                world
                    .constants
                    .binary_search_by(|(n, _)| n.as_str().cmp(sym))
                    .ok()
                    .map(|pos| const_vas[pos])
            })
            .ok_or_else(|| format!("blob 重定位符号 {sym} 没有地址"))?;
        let image_at = usize::try_from(blob_va)
            .ok()
            .and_then(|base| base.checked_add(at))
            .ok_or_else(|| "blob 偏移超出宿主".to_owned())?;
        put_u64(file, image_at, address)?;
    }
    Ok(())
}

fn write_plt_from(
    file: &mut [u8],
    imports: &[crate::NativeImport],
    defined: &SymbolMap<'_>,
) -> Result<(), String> {
    let limit = defined["__gugu_stack_limit"];
    for (index, import) in imports.iter().enumerate() {
        if import.kind != crate::NativeImportKind::Function {
            continue;
        }
        let plt = defined[plt_name(index).as_str()];
        let got = limit + 128 + index as u64 * 8;
        let disp = i64::try_from(got).unwrap_or(0) - (i64::try_from(plt).unwrap_or(0) + 6);
        let disp = i32::try_from(disp).map_err(|_| "PLT 位移超出 i32".to_owned())?;
        let mut bytes = [0xff, 0x25, 0, 0, 0, 0];
        bytes[2..].copy_from_slice(&disp.to_le_bytes());
        put_bytes(file, plt, &bytes)?;
    }
    Ok(())
}

fn write_relro_from(
    file: &mut [u8],
    limit: u64,
    import_count: usize,
    reloc_va: u64,
    relocs: &[(u64, u64)],
) -> Result<(), String> {
    let limit_at = usize::try_from(limit).map_err(|_| "栈界限超出镜像".to_owned())?;
    if limit_at + 128 > file.len() {
        return Err("栈界限超出镜像".to_owned());
    }
    file[limit_at..limit_at + 128].fill(0xff);
    for index in 0..import_count {
        put_u64(file, limit_at + 128 + index * 8, 0)?;
    }
    let mut at = usize::try_from(reloc_va).map_err(|_| "重定位表越界".to_owned())?;
    for (slot, addend) in relocs {
        put_u64(file, at, *slot)?;
        put_u64(file, at + 8, *addend)?;
        at += 16;
    }
    Ok(())
}

pub(super) fn symbol_from_fragment(
    fragment: &FragmentPayload,
    data_rewrite: &[u32],
) -> Result<ObjectSymbol, String> {
    let mut relocs = Vec::with_capacity(fragment.relocations.len());
    for reloc in &fragment.relocations {
        relocs.push(ObjectReloc {
            offset: reloc.offset,
            kind: match reloc.kind {
                RelocKind::PcRel32 => RelocKindCode::PcRel32,
                RelocKind::Abs64 => RelocKindCode::Abs64,
                RelocKind::Rva32 => RelocKindCode::Rva32,
            },
            target: reloc_name_with_rewrite(&reloc.target, data_rewrite),
            addend: reloc.addend,
        });
    }
    let aliases = if mangle::matches_instance(&fragment.symbol, &fragment.instance) {
        Vec::new()
    } else {
        vec![(mangle::mangle_instance(&fragment.instance), 0)]
    };
    Ok(ObjectSymbol {
        name: fragment.symbol.clone(),
        bytes: fragment.bytes.clone(),
        relocs,
        aliases,
    })
}

/// 登记机器片段作为一个代码符号；入口名与别名指向同一字节串。
pub(super) fn symbol_from_machine_fragment(
    blob: &fragments::FragmentBlob,
) -> Result<ObjectSymbol, String> {
    let (first, rest) = blob
        .entries
        .split_first()
        .ok_or_else(|| "登记片段缺少入口符号".to_owned())?;
    let mut relocs = Vec::with_capacity(blob.relocations.len());
    for reloc in &blob.relocations {
        if reloc.kind != RelocKind::PcRel32 {
            return Err(format!("登记片段 `{}` 只允许 PC 相对修补点", first.glue));
        }
        relocs.push(ObjectReloc {
            offset: reloc.offset,
            kind: RelocKindCode::PcRel32,
            target: reloc_name(&reloc.target),
            addend: reloc.addend,
        });
    }
    let aliases = rest
        .iter()
        .map(|entry| (blob.domain.mangle(entry.glue), entry.offset))
        .collect();
    Ok(ObjectSymbol {
        name: blob.domain.mangle(first.glue),
        bytes: blob.bytes.clone(),
        relocs,
        aliases,
    })
}

fn reloc_name_with_rewrite(target: &RelocTarget, data_rewrite: &[u32]) -> String {
    match target {
        RelocTarget::Lir(crate::lir::body::Symbol::Data(local)) => {
            mangle::const_symbol(super::codegen::remap_data(data_rewrite, *local))
        }
        _ => reloc_name(target),
    }
}

fn reloc_name(target: &RelocTarget) -> String {
    match target {
        RelocTarget::Lir(symbol) => mangle::mangle_symbol(symbol),
        RelocTarget::Cold(_) => "__gugu_cold_trap".to_owned(),
        RelocTarget::CageControl => "__gugu_cage_control".to_owned(),
    }
}

/// 只读逻辑节。
#[derive(Clone, Debug)]
pub struct Blob {
    pub name: String,
    pub bytes: Vec<u8>,
}

/// 一个待链接的代码符号。
#[derive(Clone, Debug)]
pub struct ObjectSymbol {
    pub name: String,
    pub bytes: Vec<u8>,
    pub relocs: Vec<ObjectReloc>,
    /// 同一字节串上的别名入口：名字与相对该符号起点的偏移。
    pub aliases: Vec<(String, u32)>,
}

/// 一条尚未解析的重定位。
#[derive(Clone, Debug)]
pub struct ObjectReloc {
    pub offset: u32,
    pub kind: RelocKindCode,
    pub target: String,
    pub addend: i64,
}

/// 写出前可见的重定位种类。`Unknown` 只用于拒绝路径。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RelocKindCode {
    PcRel32,
    Abs64,
    Rva32,
    #[allow(dead_code)]
    Unknown(u8),
}

/// 链接请求。`imports` 非空时才写 `PT_INTERP`。
#[derive(Clone, Debug)]
pub struct LinkRequest {
    pub entry: String,
    pub cage_bytes: u64,
    pub symbols: Vec<ObjectSymbol>,
    pub readonly: Vec<Blob>,
    pub imports: Vec<crate::NativeImport>,
    pub interpreter: Option<String>,
    /// 非空时按未解析的 C 符号名抽取 SysV ar 成员。
    pub archive: Vec<u8>,
    /// 已绑定 glue 的 mangled 符号名；这些名字缺失定义时按 `E0062` 语义失败，不再兜底。
    pub bound_glues: BTreeSet<String>,
    /// 类型描述符符号 → `.gugu.types` 内偏移；这些符号的地址由 type section 派生。
    pub type_descriptors: BTreeMap<String, u64>,
    /// 静态存储块：符号名 → 块字节数（`initialized` 字 + 值槽），按符号名升序。
    pub globals: BTreeMap<String, u64>,
    /// `.gugu.meta` 内待回填的符号地址：`(blob 内偏移, 符号名)`，按偏移升序。
    pub blob_relocations: Vec<BlobRelocation>,
}

/// 写出的 Linux 镜像。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LinuxImage {
    pub bytes: Vec<u8>,
    pub kind: String,
    pub entry: u64,
    pub reloc_count: u32,
    pub reloc_vaddr: u64,
    pub load_count: u32,
    pub interpreter: String,
    pub fingerprint: [u8; 32],
}

impl LinuxImage {
    pub fn absent() -> Self {
        Self {
            bytes: Vec::new(),
            kind: String::new(),
            entry: 0,
            reloc_count: 0,
            reloc_vaddr: 0,
            load_count: 0,
            interpreter: String::new(),
            fingerprint: [0; 32],
        }
    }
}

/// 把代码、只读节和可选动态导入收成 ELF64。
pub fn link(request: &LinkRequest) -> Result<LinuxImage, String> {
    link_owned(request.clone())
}

fn link_owned(mut request: LinkRequest) -> Result<LinuxImage, String> {
    codec::absorb_archive(&mut request)?;
    let mut processor = vec![0xff; 4096];
    processor[..64].fill(0);
    request.readonly.push(Blob {
        name: "__gugu_processor".to_owned(),
        bytes: processor,
    });
    if request.imports.is_empty() {
        link_static(&mut request)
    } else {
        let interpreter = request
            .interpreter
            .clone()
            .ok_or_else(|| "动态导入缺少解释器路径".to_owned())?;
        link_dynamic(&mut request, &interpreter)
    }
}

/// 把元数据 blob 内的符号引用直接回填到已拷贝进镜像的只读段中，零额外拷贝且不修改 `request`。
fn apply_blob_relocations_into_image(
    file: &mut [u8],
    request: &LinkRequest,
    defined: &SymbolMap<'_>,
) -> Result<(), String> {
    if request.blob_relocations.is_empty() {
        return Ok(());
    }
    let mut last_blob: Option<(&str, usize, u64)> = None;
    for relocation in &request.blob_relocations {
        if !relocation.offset.is_multiple_of(8) {
            return Err("blob 重定位偏移未对齐到 8 字节".to_owned());
        }
        let (blob_len, blob_va) = match last_blob {
            Some((name, len, va)) if name == relocation.blob => (len, va),
            _ => {
                let blob = request
                    .readonly
                    .iter()
                    .find(|blob| blob.name == relocation.blob)
                    .ok_or_else(|| format!("blob 重定位缺少 {} 段", relocation.blob))?;
                let va = *defined
                    .get(blob.name.as_str())
                    .ok_or_else(|| format!("blob 重定位缺少 {} 段", relocation.blob))?;
                last_blob = Some((blob.name.as_str(), blob.bytes.len(), va));
                (blob.bytes.len(), va)
            }
        };
        let at = usize::try_from(relocation.offset).map_err(|_| "blob 偏移超出宿主")?;
        if at.checked_add(8).is_none_or(|end| end > blob_len) {
            return Err("blob 重定位偏移越过 blob".to_owned());
        }
        let address = *defined
            .get(relocation.symbol.as_str())
            .ok_or_else(|| format!("blob 重定位符号 {} 没有地址", relocation.symbol))?;
        let image_at = usize::try_from(blob_va)
            .ok()
            .and_then(|base| base.checked_add(at))
            .ok_or_else(|| "blob 偏移超出宿主".to_owned())?;
        put_u64(file, image_at, address)?;
    }
    Ok(())
}

fn link_static(request: &mut LinkRequest) -> Result<LinuxImage, String> {
    if request
        .symbols
        .iter()
        .any(|symbol| symbol.name.starts_with("~gugu_export_"))
    {
        request.readonly.extend(dynamic::blobs(request)?);
    }
    finish(request, None, "static-pie")
}

fn link_dynamic(request: &mut LinkRequest, interpreter: &str) -> Result<LinuxImage, String> {
    let mut path = interpreter.as_bytes().to_vec();
    path.push(0);
    request.readonly.insert(
        0,
        Blob {
            name: ".interp".to_owned(),
            bytes: path,
        },
    );
    request.readonly.extend(dynamic::blobs(request)?);
    finish(request, Some(interpreter.to_owned()), "dynamic-pie")
}

fn finish(
    request: &LinkRequest,
    interpreter: Option<String>,
    kind: &str,
) -> Result<LinuxImage, String> {
    let phnum: u16 = 5
        + u16::from(interpreter.is_some())
        + u16::from(request.readonly.iter().any(|blob| blob.name == ".dynamic"));
    let header_end = 64 + u64::from(phnum) * 56;
    let (defined, text_end) = defined_layout(request, header_end)?;
    if !defined.contains_key(request.entry.as_str()) {
        return Err(format!("入口符号 {} 不存在", request.entry));
    }
    let start = *defined
        .get("_start")
        .ok_or_else(|| "rt0 入口缺失".to_owned())?;
    let (resolved_targets, relocs) = resolve_and_collect_relocs(request, &defined)?;
    let limit_va = defined["__gugu_stack_limit"];
    let reloc_va = reloc_table_va(limit_va, request)?;
    let relro_end = reloc_va + relocs.len() as u64 * 16;
    let rw_va = align_down(limit_va, PAGE);
    // 静态块排在启动载荷之后，可写区必须覆盖到最后一个块，否则它们落在映射之外。
    let payload_end = defined["__gugu_rt0_payload"] + entry::Rt0Payload::bytes();
    let mut rw_end = payload_end.max(
        defined["__gugu_cage_control"]
            + u64::from(crate::runtime::cage_control::CageControlRecord::byte_len()),
    );
    for (name, bytes) in &request.globals {
        let address = defined
            .get(name.as_str())
            .ok_or_else(|| format!("静态块 {name} 没有地址"))?;
        rw_end = rw_end.max(address.saturating_add(*bytes));
    }
    let rw_end = align_up(rw_end, PAGE)?;
    let image = assemble(
        request,
        &defined,
        text_end,
        &resolved_targets,
        interpreter.as_deref(),
        phnum,
        &relocs,
        rw_va,
        rw_end,
        relro_end,
    )?;
    let mut out = LinuxImage {
        bytes: image,
        kind: kind.to_owned(),
        entry: start,
        reloc_count: u32::try_from(relocs.len()).unwrap_or(u32::MAX),
        reloc_vaddr: reloc_va,
        load_count: 3,
        interpreter: interpreter.unwrap_or_default(),
        fingerprint: [0; 32],
    };
    out.fingerprint = fingerprint(&out.bytes);
    confirm_bias_zero(&out.bytes, out.reloc_vaddr, out.reloc_count)?;
    Ok(out)
}

fn confirm_bias_zero(file: &[u8], reloc_vaddr: u64, count: u32) -> Result<(), String> {
    if count == 0 {
        return Ok(());
    }
    let mut at = usize::try_from(reloc_vaddr).map_err(|_| "重定位表越界".to_owned())?;
    for _ in 0..count {
        let slot = read_u64(file, at)?;
        let addend = read_u64(file, at + 8)?;
        let where_at = usize::try_from(slot).map_err(|_| "重定位槽越界".to_owned())?;
        let current = read_u64(file, where_at).map_err(|_| "写入越界".to_owned())?;
        if current != addend {
            return Err("加载偏移为 0 时相对重定位必须保持已写出的 addend".to_owned());
        }
        at += 16;
    }
    Ok(())
}

fn defined_layout<'a>(
    request: &'a LinkRequest,
    header_end: u64,
) -> Result<(SymbolMap<'a>, u64), String> {
    let text_off = align_up(header_end, 16)?;
    let mut cursor = text_off;
    let estimated = request.symbols.len() + request.readonly.len() + request.globals.len() + 64;
    let mut map: SymbolMap<'a> = SymbolMap::with_capacity_and_hasher(estimated, Default::default());
    cursor = place(
        &mut map,
        Cow::Borrowed("_start"),
        cursor,
        rt0_code_len(has_environ(request)),
    )?;
    cursor = place(
        &mut map,
        Cow::Borrowed("__gugu_rt0_params"),
        cursor,
        entry::rt0_params::BYTES,
    )?;
    cursor = place(&mut map, Cow::Borrowed("__gugu_cold_trap"), cursor, 2)?;
    cursor = place(&mut map, Cow::Borrowed("__gugu_syscall_write"), cursor, 8)?;
    cursor = place(&mut map, Cow::Borrowed("__gugu_syscall_mmap"), cursor, 8)?;
    cursor = place(&mut map, Cow::Borrowed("__gugu_stub_ret"), cursor, 1)?;
    cursor = place(&mut map, Cow::Borrowed("__gugu_stub_exit"), cursor, 8)?;
    for (index, import) in request.imports.iter().enumerate() {
        if import.kind != crate::NativeImportKind::Function {
            continue;
        }
        let key = plt_name(index);
        let va = cursor;
        cursor = place(&mut map, Cow::Owned(key), cursor, PLT_LEN)?;
        map.entry(Cow::Borrowed(import.name.as_str())).or_insert(va);
    }
    let mut text_end = cursor;
    cursor = align_up(cursor, 16)?;
    let mut order: Vec<usize> = (0..request.symbols.len()).collect();
    order.sort_unstable_by(|left, right| {
        request.symbols[*left]
            .name
            .cmp(&request.symbols[*right].name)
    });
    let mut rva_cursor = 0_u64;
    let fragment_base = cursor;
    for index in order {
        rva_cursor = align_up(rva_cursor, 16)?;
        let symbol = &request.symbols[index];
        if map.contains_key(symbol.name.as_str()) {
            return Err(format!("符号 {} 重复定义", symbol.name));
        }
        map.insert(
            Cow::Borrowed(symbol.name.as_str()),
            fragment_base + rva_cursor,
        );
        for (alias, offset) in &symbol.aliases {
            if map
                .insert(
                    Cow::Borrowed(alias.as_str()),
                    fragment_base + rva_cursor + u64::from(*offset),
                )
                .is_some()
            {
                return Err(format!("符号 {alias} 重复定义"));
            }
        }
        let span = (symbol.bytes.len() as u64).max(1);
        rva_cursor = rva_cursor.saturating_add(span);
    }
    if !request.symbols.is_empty() {
        text_end = fragment_base + rva_cursor;
    }
    cursor = fragment_base + rva_cursor;
    let ro_va = align_up(cursor, PAGE)?;
    let mut ro_cursor = ro_va;
    for blob in &request.readonly {
        ro_cursor = align_up(ro_cursor, 16)?;
        map.insert(Cow::Borrowed(blob.name.as_str()), ro_cursor);
        ro_cursor = ro_cursor.saturating_add(blob.bytes.len() as u64);
    }
    let rw_va = align_up(ro_cursor, PAGE)?;
    map.insert(Cow::Borrowed("__gugu_stack_limit"), rw_va);
    for (index, import) in request.imports.iter().enumerate() {
        let got = rw_va + 128 + u64::try_from(index).map_err(|_| "GOT 下标溢出")? * 8;
        map.insert(Cow::Owned(format!("__gugu_got_{}", import.name)), got);
    }
    // 保留可写区紧接重定位表之后并独占页：rt0 只把只读区收尾，保留区保持可写。
    let mut reserved = align_up(
        reloc_table_va(rw_va, request)? + reloc_count(request)? * 16,
        PAGE,
    )?;
    map.insert(Cow::Borrowed("__gugu_initial_slot"), reserved);
    reserved = align_up(reserved + SLOT_BYTES, 64)?;
    map.insert(Cow::Borrowed("__gugu_runtime_state"), reserved);
    map.insert(
        Cow::Borrowed("__gugu_callback_control"),
        reserved + entry::state::CALLBACK,
    );
    // mailbox 是 runtime 状态区首部的别名：morestack 与返回哨兵片段都按这个符号打补丁。
    map.insert(
        Cow::Borrowed(mangle::runtime_cached("morestack_mailbox")),
        reserved,
    );
    reserved = align_up(reserved + STATE_BYTES, 8)?;
    map.insert(Cow::Borrowed("__gugu_rt0_payload"), reserved);
    reserved = align_up(reserved + entry::Rt0Payload::bytes(), 16)?;
    map.insert(Cow::Borrowed("__gugu_cage_control"), reserved);
    reserved += u64::from(crate::runtime::cage_control::CageControlRecord::byte_len());
    // Windows 信号回调邮箱：SetConsoleCtrlHandler 回调无上下文，经该单元找到 ctl 页。
    map.insert(Cow::Borrowed("__gugu_signal_mailbox"), reserved);
    reserved += 16;
    // 静态块放在载荷之后：符号本身是可写数据，值槽必须能被 release 写入。
    for (name, bytes) in &request.globals {
        if map.contains_key(name.as_str()) {
            return Err(format!("静态块 {name} 与已有符号重名"));
        }
        reserved = align_up(reserved, 16)?;
        map.insert(Cow::Borrowed(name.as_str()), reserved);
        reserved = reserved
            .checked_add(*bytes)
            .ok_or_else(|| "静态块地址溢出".to_owned())?;
    }
    map.insert(Cow::Borrowed("__gugu_fragments_base"), fragment_base);
    let _ = text_off;
    Ok((map, text_end))
}

/// 初始协程槽保留字节数：`CoroutineSlot` 与对齐余量。
const SLOT_BYTES: u64 = entry::INITIAL_SLOT_BYTES;
/// runtime 状态区保留字节数：首部是 `MorestackMailbox`。
const STATE_BYTES: u64 = entry::RUNTIME_STATE_BYTES;

/// 相对重定位条数：符号里的 Abs64 与实际存在的启动载荷地址字段。
fn reloc_count(request: &LinkRequest) -> Result<u64, String> {
    let abs = request
        .symbols
        .iter()
        .flat_map(|symbol| &symbol.relocs)
        .filter(|reloc| reloc.kind == RelocKindCode::Abs64)
        .count();
    let optional = [TYPE_SECTION_NAME, GC_METADATA_NAME]
        .iter()
        .filter(|name| request.readonly.iter().any(|blob| blob.name == **name))
        .count();
    u64::try_from(abs + PAYLOAD_RELOCS + optional).map_err(|_| "重定位条数溢出".to_owned())
}

/// 启动载荷中需重定位的地址：入口、槽、状态、哨兵、栈图、展开表与函数基址。
const PAYLOAD_RELOCS: usize = 7;

fn place<'a>(
    map: &mut SymbolMap<'a>,
    name: Cow<'a, str>,
    at: u64,
    len: u64,
) -> Result<u64, String> {
    map.insert(name, at);
    at.checked_add(len).ok_or_else(|| "镜像地址溢出".to_owned())
}

fn rt0_code_len(environment: bool) -> u64 {
    u64::try_from(codec::rt0_bytes(0, environment).len()).expect("rt0 长度适配 u64")
}

fn has_environ(request: &LinkRequest) -> bool {
    request
        .imports
        .iter()
        .any(|import| import.name == "environ" && import.kind == crate::NativeImportKind::Data)
}

/// rt0 机器码长度：参数块紧随其后，测试与放置共用同一来源。
pub fn rt0_len() -> u64 {
    rt0_code_len(false)
}

type ResolvedRelocs = (Vec<u64>, Vec<(u64, u64)>);

/// 单遍校验并解析所有符号重定位，返回与 `symbols[*].relocs[*]` 一一对应的目标地址以及
/// 排序后的 `R_X86_64_RELATIVE` 表，避免在校验、收集与写出三阶段重复查表。
fn resolve_and_collect_relocs(
    request: &LinkRequest,
    defined: &SymbolMap<'_>,
) -> Result<ResolvedRelocs, String> {
    let total_relocs: usize = request.symbols.iter().map(|s| s.relocs.len()).sum();
    let mut seen: HashSet<u64> =
        HashSet::with_capacity_and_hasher(total_relocs, Default::default());
    let mut resolved = Vec::with_capacity(total_relocs);
    let mut relocs = Vec::with_capacity(PAYLOAD_RELOCS + 8);
    for symbol in &request.symbols {
        let base = *defined
            .get(symbol.name.as_str())
            .ok_or_else(|| format!("符号 {} 没有地址", symbol.name))?;
        for reloc in &symbol.relocs {
            let slot = base + u64::from(reloc.offset);
            if !seen.insert(slot) {
                return Err(format!("重定位槽 {slot:#x} 重复"));
            }
            let target = resolve_target(&reloc.target, defined, request)?;
            match reloc.kind {
                RelocKindCode::PcRel32 => {
                    let _ = pc_rel32(slot, target, reloc.addend)?;
                }
                RelocKindCode::Abs64 => {
                    let addend = u64::try_from(
                        i64::try_from(target)
                            .unwrap_or(0)
                            .saturating_add(reloc.addend),
                    )
                    .unwrap_or(0);
                    relocs.push((slot, addend));
                }
                RelocKindCode::Rva32 => {}
                RelocKindCode::Unknown(kind) => {
                    return Err(format!("未知重定位 {kind}"));
                }
            }
            resolved.push(target);
        }
    }
    // 启动载荷的地址字段：写出链接期值，rt0 按同一批对补上加载偏移。
    let payload = defined["__gugu_rt0_payload"];
    let entry = defined[request.entry.as_str()];
    let slot = defined["__gugu_initial_slot"];
    let state = defined["__gugu_runtime_state"];
    relocs.push((
        payload + u64::try_from(offset_of!(entry::Rt0Payload, main_entry)).expect("字段偏移"),
        entry,
    ));
    relocs.push((
        payload + u64::try_from(offset_of!(entry::Rt0Payload, initial_slot)).expect("字段偏移"),
        slot,
    ));
    relocs.push((
        payload + u64::try_from(offset_of!(entry::Rt0Payload, runtime_state)).expect("字段偏移"),
        state,
    ));
    relocs.push((
        payload + u64::try_from(offset_of!(entry::Rt0Payload, main_return)).expect("字段偏移"),
        resolve_target(mangle::runtime_cached("main_return"), defined, request)?,
    ));
    relocs.push((
        payload + u64::try_from(offset_of!(entry::Rt0Payload, stackmap)).expect("字段偏移"),
        defined[".gugu.stackmap"],
    ));
    relocs.push((
        payload + u64::try_from(offset_of!(entry::Rt0Payload, fragment_base)).expect("字段偏移"),
        defined["__gugu_fragments_base"],
    ));
    relocs.push((
        payload + u64::try_from(offset_of!(entry::Rt0Payload, unwind)).expect("字段偏移"),
        defined[".eh_frame"],
    ));
    // 类型段与 metadata blob 的地址同样由 rt0 补加载偏移；段不存在时字段是 0，不能登记成
    // 「0 + bias」——那会指向加载基址而不是空。
    if let Some(types) = defined.get(TYPE_SECTION_NAME).copied() {
        relocs.push((
            payload + u64::try_from(offset_of!(entry::Rt0Payload, gc_types)).expect("字段偏移"),
            types,
        ));
    }
    if let Some(meta) = defined.get(GC_METADATA_NAME).copied() {
        relocs.push((
            payload + u64::try_from(offset_of!(entry::Rt0Payload, gc_meta)).expect("字段偏移"),
            meta,
        ));
    }
    relocs.sort_by_key(|item| item.0);
    Ok((resolved, relocs))
}

fn resolve_target(
    name: &str,
    defined: &SymbolMap<'_>,
    request: &LinkRequest,
) -> Result<u64, String> {
    if let Some(va) = defined.get(name) {
        return Ok(*va);
    }
    // 类型描述符落在真实 type section 的记录上；section 缺席说明 metadata 没有写出。
    if let Some(offset) = request.type_descriptors.get(name) {
        let base = defined
            .get(TYPE_SECTION_NAME)
            .ok_or_else(|| format!("类型描述符 {name} 缺少 type section"))?;
        return Ok(base + offset);
    }
    if request.bound_glues.contains(name) {
        return Err(format!("runtime glue {name} 绑定在镜像内没有定义"));
    }
    Ok(defined["__gugu_stub_exit"])
}

pub fn claim_slot(seen: &mut BTreeSet<u64>, slot: u64) -> Result<(), String> {
    if !seen.insert(slot) {
        return Err(format!("重定位槽 {slot:#x} 重复"));
    }
    Ok(())
}

/// PC 相对位移必须落在 i32。`from` 是字段地址，PC 为 `from + 4`。
#[inline(always)]
pub fn pc_rel32(from: u64, to: u64, addend: i64) -> Result<i32, String> {
    #[cold]
    fn overflow_err(msg: &'static str) -> String {
        msg.to_owned()
    }
    #[cold]
    fn range_err(disp: i64) -> String {
        format!("PC 相对位移 {disp} 超出 i32")
    }
    let pc = i64::try_from(from)
        .ok()
        .and_then(|value| value.checked_add(4))
        .ok_or_else(|| overflow_err("PC 溢出"))?;
    let target = i64::try_from(to).map_err(|_| overflow_err("目标地址溢出"))?;
    let disp = target
        .checked_sub(pc)
        .and_then(|value| value.checked_add(addend))
        .ok_or_else(|| overflow_err("PC 相对位移溢出"))?;
    i32::try_from(disp).map_err(|_| range_err(disp))
}

/// 可写且可执行的段是非法节权限。
pub fn reject_writable_executable(write: bool, execute: bool) -> Result<(), String> {
    if write && execute {
        return Err("节权限不能同时可写可执行".to_owned());
    }
    Ok(())
}

fn reloc_table_va(limit: u64, request: &LinkRequest) -> Result<u64, String> {
    align_up(limit + 128 + got_bytes(request), 16)
}

fn got_bytes(request: &LinkRequest) -> u64 {
    request.imports.len() as u64 * 8
}

fn plt_name(index: usize) -> String {
    format!("__gugu_plt_{index}")
}

#[expect(
    clippy::too_many_arguments,
    reason = "ELF 组装需要符号表、重定位与各段边界"
)]
fn assemble(
    request: &LinkRequest,
    defined: &SymbolMap<'_>,
    text_end: u64,
    resolved_targets: &[u64],
    interpreter: Option<&str>,
    phnum: u16,
    relocs: &[(u64, u64)],
    rw_va: u64,
    rw_end: u64,
    protect_end: u64,
) -> Result<Vec<u8>, String> {
    let start = defined["_start"];
    let ro_va = align_up(text_end, PAGE)?;
    let ro_end = readonly_end(request, defined, ro_va)?;
    let mut file = vec![0_u8; rw_end as usize];
    write_ehdr(&mut file, start, phnum)?;
    let interp = interpreter.and_then(|path| {
        defined
            .get(".interp")
            .map(|va| (*va, path.len() as u64 + 1))
    });
    let dynamic = dynamic_span(request, defined);
    write_phdrs(
        &mut file, phnum, text_end, ro_va, ro_end, rw_va, rw_end, interp, dynamic,
    )?;
    write_text(&mut file, request, defined, resolved_targets)?;
    write_readonly(&mut file, request, defined)?;
    apply_blob_relocations_into_image(&mut file, request, defined)?;
    dynamic::patch(&mut file, defined, request)?;
    write_relro(&mut file, request, defined, relocs)?;
    write_payload(&mut file, defined, request)?;
    let cage = crate::runtime::cage_control::CageControlRecord::boot_bytes(request.cage_bytes);
    let at = defined["__gugu_cage_control"] as usize;
    file[at..at + cage.len()].copy_from_slice(&cage);
    write_params(&mut file, defined, request, relocs, rw_va, protect_end)?;
    reject_writable_executable(false, true)?;
    Ok(file)
}

fn dynamic_span(request: &LinkRequest, defined: &SymbolMap<'_>) -> Option<(u64, u64)> {
    let va = *defined.get(".dynamic")?;
    let len = request
        .readonly
        .iter()
        .find(|blob| blob.name == ".dynamic")
        .map(|blob| blob.bytes.len() as u64)
        .unwrap_or(0);
    Some((va, len))
}

fn readonly_end(request: &LinkRequest, defined: &SymbolMap<'_>, ro_va: u64) -> Result<u64, String> {
    let mut end = ro_va;
    for blob in &request.readonly {
        if let Some(va) = defined.get(blob.name.as_str()) {
            end = end.max(va + blob.bytes.len() as u64);
        }
    }
    Ok(end.max(ro_va))
}

fn write_ehdr(file: &mut [u8], entry: u64, phnum: u16) -> Result<(), String> {
    if file.len() < 64 {
        return Err("镜像装不下 ELF 头".to_owned());
    }
    file[0..4].copy_from_slice(&[0x7f, b'E', b'L', b'F']);
    file[4] = 2;
    file[5] = 1;
    file[6] = 1;
    put_u16(file, 16, ET_DYN)?;
    put_u16(file, 18, EM_X86_64)?;
    put_u32(file, 20, 1)?;
    put_u64(file, 24, entry)?;
    put_u64(file, 32, 64)?;
    put_u64(file, 40, 0)?;
    put_u16(file, 52, 64)?;
    put_u16(file, 54, 56)?;
    put_u16(file, 56, phnum)?;
    put_u16(file, 58, 64)?;
    put_u16(file, 60, 0)?;
    put_u16(file, 62, 0)?;
    Ok(())
}

#[expect(clippy::too_many_arguments, reason = "程序头表由各段边界逐项决定")]
fn write_phdrs(
    file: &mut [u8],
    phnum: u16,
    text_end: u64,
    ro_va: u64,
    ro_end: u64,
    rw_va: u64,
    rw_end: u64,
    interp: Option<(u64, u64)>,
    dynamic: Option<(u64, u64)>,
) -> Result<(), String> {
    let mut index = 0_u16;
    write_phdr(
        file,
        index,
        PT_PHDR,
        PF_R,
        64,
        64,
        u64::from(phnum) * 56,
        u64::from(phnum) * 56,
        8,
    )?;
    index += 1;
    if let Some((va, len)) = interp {
        write_phdr(file, index, PT_INTERP, PF_R, va, va, len, len, 1)?;
        index += 1;
    }
    write_phdr(
        file,
        index,
        PT_LOAD,
        PF_R | PF_X,
        0,
        0,
        text_end,
        text_end,
        PAGE,
    )?;
    index += 1;
    let ro_len = ro_end.saturating_sub(ro_va);
    write_phdr(
        file, index, PT_LOAD, PF_R, ro_va, ro_va, ro_len, ro_len, PAGE,
    )?;
    index += 1;
    let rw_len = rw_end.saturating_sub(rw_va);
    write_phdr(
        file,
        index,
        PT_LOAD,
        PF_R | PF_W,
        rw_va,
        rw_va,
        rw_len,
        rw_len,
        PAGE,
    )?;
    index += 1;
    if let Some((va, len)) = dynamic {
        write_phdr(file, index, PT_DYNAMIC, PF_R, va, va, len, len, 8)?;
        index += 1;
    }
    // 动态 loader 先处理 GOT；自重定位和运行时状态由 rt0 初始化后再封闭精确范围。
    let loader_relro_len = if dynamic.is_some() { 0 } else { rw_len };
    write_phdr(
        file,
        index,
        PT_GNU_RELRO,
        PF_R,
        rw_va,
        rw_va,
        loader_relro_len,
        loader_relro_len,
        1,
    )?;
    Ok(())
}

#[expect(clippy::too_many_arguments, reason = "参数与 ELF 程序头字段一一对应")]
fn write_phdr(
    file: &mut [u8],
    index: u16,
    kind: u32,
    flags: u32,
    offset: u64,
    vaddr: u64,
    filesz: u64,
    memsz: u64,
    align: u64,
) -> Result<(), String> {
    let at = 64 + usize::from(index) * 56;
    put_u32(file, at, kind)?;
    put_u32(file, at + 4, flags)?;
    put_u64(file, at + 8, offset)?;
    put_u64(file, at + 16, vaddr)?;
    put_u64(file, at + 24, vaddr)?;
    put_u64(file, at + 32, filesz)?;
    put_u64(file, at + 40, memsz)?;
    put_u64(file, at + 48, align)?;
    Ok(())
}

fn write_text(
    file: &mut [u8],
    request: &LinkRequest,
    defined: &SymbolMap<'_>,
    resolved_targets: &[u64],
) -> Result<(), String> {
    let start = defined["_start"] as usize;
    let code = codec::rt0_bytes(
        i32::try_from(defined["__gugu_rt0_params"] - defined["_start"] - 7).unwrap_or(0),
        has_environ(request),
    );
    file[start..start + code.len()].copy_from_slice(&code);
    put_bytes(file, defined["__gugu_cold_trap"], &[0x0f, 0x0b])?;
    put_bytes(
        file,
        defined["__gugu_syscall_write"],
        &[0xb8, 1, 0, 0, 0, 0x0f, 0x05, 0xc3],
    )?;
    put_bytes(
        file,
        defined["__gugu_syscall_mmap"],
        &[0xb8, 9, 0, 0, 0, 0x0f, 0x05, 0xc3],
    )?;
    put_bytes(file, defined["__gugu_stub_ret"], &[0xc3])?;
    put_bytes(
        file,
        defined["__gugu_stub_exit"],
        &[0xb8, 60, 0, 0, 0, 0x0f, 0x05, 0xc3],
    )?;
    write_plt(file, request, defined)?;
    let mut target_cursor = 0_usize;
    for symbol in &request.symbols {
        let va = defined[symbol.name.as_str()] as usize;
        let end = va
            .checked_add(symbol.bytes.len())
            .ok_or_else(|| format!("符号 {} 超出镜像", symbol.name))?;
        if end > file.len() {
            return Err(format!("符号 {} 超出镜像", symbol.name));
        }
        file[va..end].copy_from_slice(&symbol.bytes);
        for reloc in &symbol.relocs {
            let width = match reloc.kind {
                RelocKindCode::PcRel32 | RelocKindCode::Rva32 => 4,
                RelocKindCode::Abs64 => 8,
                RelocKindCode::Unknown(_) => 0,
            };
            if reloc.offset as usize + width > symbol.bytes.len() {
                return Err(format!("重定位超出符号 {}", symbol.name));
            }
            let target = resolved_targets[target_cursor];
            target_cursor += 1;
            apply_link_reloc(file, va, reloc, target)?;
        }
    }
    Ok(())
}

fn write_plt(
    file: &mut [u8],
    request: &LinkRequest,
    defined: &SymbolMap<'_>,
) -> Result<(), String> {
    let limit = defined["__gugu_stack_limit"];
    for index in 0..request.imports.len() {
        if request.imports[index].kind != crate::NativeImportKind::Function {
            continue;
        }
        let plt = defined[plt_name(index).as_str()];
        let got = limit + 128 + index as u64 * 8;
        let disp = i64::try_from(got).unwrap_or(0) - (i64::try_from(plt).unwrap_or(0) + 6);
        let disp = i32::try_from(disp).map_err(|_| "PLT 位移超出 i32".to_owned())?;
        let mut bytes = [0xff, 0x25, 0, 0, 0, 0];
        bytes[2..].copy_from_slice(&disp.to_le_bytes());
        put_bytes(file, plt, &bytes)?;
    }
    Ok(())
}

fn apply_link_reloc(
    file: &mut [u8],
    base: usize,
    reloc: &ObjectReloc,
    target: u64,
) -> Result<(), String> {
    let slot = base + reloc.offset as usize;
    match reloc.kind {
        RelocKindCode::PcRel32 => {
            let disp = pc_rel32(slot as u64, target, reloc.addend)?;
            file[slot..slot + 4].copy_from_slice(&disp.to_le_bytes());
        }
        RelocKindCode::Abs64 => {
            let addend = i64::try_from(target)
                .unwrap_or(0)
                .saturating_add(reloc.addend);
            file[slot..slot + 8].copy_from_slice(&addend.to_le_bytes());
        }
        RelocKindCode::Rva32 => {
            let value = u32::try_from(target).map_err(|_| "RVA 超出 u32".to_owned())?;
            file[slot..slot + 4].copy_from_slice(&value.to_le_bytes());
        }
        RelocKindCode::Unknown(kind) => return Err(format!("未知重定位 {kind}")),
    }
    Ok(())
}

fn write_readonly(
    file: &mut [u8],
    request: &LinkRequest,
    defined: &SymbolMap<'_>,
) -> Result<(), String> {
    for blob in &request.readonly {
        let Some(va) = defined.get(blob.name.as_str()) else {
            continue;
        };
        put_bytes(file, *va, &blob.bytes)?;
    }
    Ok(())
}

fn write_relro(
    file: &mut [u8],
    request: &LinkRequest,
    defined: &SymbolMap<'_>,
    relocs: &[(u64, u64)],
) -> Result<(), String> {
    let limit = defined["__gugu_stack_limit"];
    let limit_at = usize::try_from(limit).map_err(|_| "栈界限超出镜像".to_owned())?;
    if limit_at + 128 > file.len() {
        return Err("栈界限超出镜像".to_owned());
    }
    file[limit_at..limit_at + 128].fill(0xff);
    for index in 0..request.imports.len() {
        put_u64(file, limit_at + 128 + index * 8, 0)?;
    }
    let mut at =
        usize::try_from(reloc_table_va(limit, request)?).map_err(|_| "重定位表越界".to_owned())?;
    for (slot, addend) in relocs {
        put_u64(file, at, *slot)?;
        put_u64(file, at + 8, *addend)?;
        at += 16;
    }
    Ok(())
}

fn write_params(
    file: &mut [u8],
    defined: &SymbolMap<'_>,
    request: &LinkRequest,
    relocs: &[(u64, u64)],
    rw_va: u64,
    protect_end: u64,
) -> Result<(), String> {
    use entry::rt0_params;
    let entry = *defined
        .get(request.entry.as_str())
        .ok_or_else(|| format!("入口符号 {} 不存在", request.entry))?;
    let params = defined["__gugu_rt0_params"] as usize;
    let mut words = [0_u64; rt0_params::WORDS];
    words[rt0_params::BIAS_BASELINE] = 64;
    words[rt0_params::RELOC_TABLE] = reloc_table_va(defined["__gugu_stack_limit"], request)?;
    words[rt0_params::RELOC_COUNT] = relocs.len() as u64;
    words[rt0_params::PROTECT_VA] = rw_va;
    words[rt0_params::PROTECT_LEN] = protect_end - rw_va;
    words[rt0_params::ENTRY] = entry;
    words[rt0_params::BOOT_R14] = defined["__gugu_initial_slot"];
    words[rt0_params::PROCESSOR] = defined["__gugu_processor"];
    words[rt0_params::RT0_START] = rt0_start(defined, request);
    words[rt0_params::PAYLOAD_VA] = defined["__gugu_rt0_payload"];
    words[rt0_params::PAYLOAD_LEN] = entry::Rt0Payload::bytes();
    words[rt0_params::INITIAL_SLOT] = defined["__gugu_initial_slot"];
    words[rt0_params::RUNTIME_STATE] = defined["__gugu_runtime_state"];
    words[rt0_params::COROUTINE_ENTER] =
        resolve_target(mangle::runtime_cached("coroutine_enter"), defined, request)?;
    if has_environ(request) {
        words[14] = defined["__gugu_got_environ"];
    }
    for (index, word) in words.iter().enumerate() {
        put_u64(file, params + index * 8, *word)?;
    }
    Ok(())
}

/// 镜像 runtime 入口；未登记的独立链接测试仍使用直调入口。
fn rt0_start(defined: &SymbolMap<'_>, request: &LinkRequest) -> u64 {
    let name = mangle::runtime_cached("rt0_start");
    defined
        .get(name)
        .copied()
        .filter(|_| request.bound_glues.contains(name))
        .unwrap_or(0)
}

/// 启动载荷：地址字段写成链接期值，由 `relative_relocs` 登记的同名对在 rt0 里补上加载偏移。
fn write_payload(
    file: &mut [u8],
    defined: &SymbolMap<'_>,
    request: &LinkRequest,
) -> Result<(), String> {
    let payload = usize::try_from(defined["__gugu_rt0_payload"])
        .map_err(|_| "载荷地址超出宿主".to_owned())?;
    let entry = *defined
        .get(request.entry.as_str())
        .ok_or_else(|| format!("入口符号 {} 不存在", request.entry))?;
    let fields = [
        (
            offset_of!(entry::Rt0Payload, revision),
            entry::Rt0Payload::REVISION,
        ),
        (offset_of!(entry::Rt0Payload, main_entry), entry),
        (
            offset_of!(entry::Rt0Payload, initial_slot),
            defined["__gugu_initial_slot"],
        ),
        (
            offset_of!(entry::Rt0Payload, runtime_state),
            defined["__gugu_runtime_state"],
        ),
        (
            offset_of!(entry::Rt0Payload, main_return),
            resolve_target(mangle::runtime_cached("main_return"), defined, request)?,
        ),
        (
            offset_of!(entry::Rt0Payload, stackmap),
            defined[".gugu.stackmap"],
        ),
        (
            offset_of!(entry::Rt0Payload, fragment_base),
            defined["__gugu_fragments_base"],
        ),
        (
            offset_of!(entry::Rt0Payload, stackmap_len),
            u64::try_from(
                request
                    .readonly
                    .iter()
                    .find(|blob| blob.name == ".gugu.stackmap")
                    .ok_or_else(|| "启动载荷缺少栈图节".to_owned())?
                    .bytes
                    .len(),
            )
            .map_err(|_| "栈图节长度溢出".to_owned())?,
        ),
        (offset_of!(entry::Rt0Payload, unwind), defined[".eh_frame"]),
        (
            offset_of!(entry::Rt0Payload, unwind_len),
            u64::try_from(
                request
                    .readonly
                    .iter()
                    .find(|blob| blob.name == ".eh_frame")
                    .ok_or_else(|| "启动载荷缺少展开节".to_owned())?
                    .bytes
                    .len(),
            )
            .map_err(|_| "展开节长度溢出".to_owned())?,
        ),
        (
            offset_of!(entry::Rt0Payload, gc_types),
            defined.get(TYPE_SECTION_NAME).copied().unwrap_or(0),
        ),
        (
            offset_of!(entry::Rt0Payload, gc_types_len),
            request
                .readonly
                .iter()
                .find(|blob| blob.name == TYPE_SECTION_NAME)
                .map_or(Ok(0), |blob| {
                    u64::try_from(blob.bytes.len()).map_err(|_| "类型节长度溢出".to_owned())
                })?,
        ),
        (
            offset_of!(entry::Rt0Payload, gc_meta),
            defined.get(GC_METADATA_NAME).copied().unwrap_or(0),
        ),
        (
            offset_of!(entry::Rt0Payload, gc_meta_len),
            request
                .readonly
                .iter()
                .find(|blob| blob.name == GC_METADATA_NAME)
                .map_or(Ok(0), |blob| {
                    u64::try_from(blob.bytes.len()).map_err(|_| "GC metadata 节长度溢出".to_owned())
                })?,
        ),
    ];
    for (offset, value) in fields {
        put_u64(file, payload + offset, value)?;
    }
    Ok(())
}

fn put_bytes(file: &mut [u8], va: u64, bytes: &[u8]) -> Result<(), String> {
    let at = usize::try_from(va).map_err(|_| "地址超出宿主".to_owned())?;
    let end = at
        .checked_add(bytes.len())
        .ok_or_else(|| "写入越界".to_owned())?;
    if end > file.len() {
        return Err("写入越界".to_owned());
    }
    file[at..end].copy_from_slice(bytes);
    Ok(())
}

fn put_u16(file: &mut [u8], at: usize, value: u16) -> Result<(), String> {
    let end = at.checked_add(2).ok_or_else(|| "写入越界".to_owned())?;
    file.get_mut(at..end)
        .ok_or_else(|| "写入越界".to_owned())?
        .copy_from_slice(&value.to_le_bytes());
    Ok(())
}

fn put_u32(file: &mut [u8], at: usize, value: u32) -> Result<(), String> {
    let end = at.checked_add(4).ok_or_else(|| "写入越界".to_owned())?;
    file.get_mut(at..end)
        .ok_or_else(|| "写入越界".to_owned())?
        .copy_from_slice(&value.to_le_bytes());
    Ok(())
}

fn put_u64(file: &mut [u8], at: usize, value: u64) -> Result<(), String> {
    let end = at.checked_add(8).ok_or_else(|| "写入越界".to_owned())?;
    file.get_mut(at..end)
        .ok_or_else(|| "写入越界".to_owned())?
        .copy_from_slice(&value.to_le_bytes());
    Ok(())
}

/// 按 rt0 的同一公式回填相对重定位。`bias` 是加载偏移。
pub fn apply_relative(
    file: &mut [u8],
    reloc_vaddr: u64,
    count: u32,
    bias: u64,
) -> Result<(), String> {
    let mut at = usize::try_from(reloc_vaddr).map_err(|_| "重定位表越界".to_owned())?;
    for _ in 0..count {
        let slot = read_u64(file, at)?;
        let addend = read_u64(file, at + 8)?;
        let where_at = usize::try_from(slot).map_err(|_| "重定位槽越界".to_owned())?;
        let value = addend.wrapping_add(bias);
        put_u64(file, where_at, value)?;
        at += 16;
    }
    Ok(())
}

fn read_u64(file: &[u8], at: usize) -> Result<u64, String> {
    let end = at.checked_add(8).ok_or_else(|| "读取越界".to_owned())?;
    let bytes: [u8; 8] = file
        .get(at..end)
        .ok_or_else(|| "读取越界".to_owned())?
        .try_into()
        .map_err(|_| "读取越界".to_owned())?;
    Ok(u64::from_le_bytes(bytes))
}

fn fingerprint(bytes: &[u8]) -> [u8; 32] {
    *blake3::Hasher::new_derive_key("gugu-elf64-image-v1")
        .update(bytes)
        .finalize()
        .as_bytes()
}

#[inline(always)]
fn align_up(value: u64, align: u64) -> Result<u64, String> {
    if !align.is_power_of_two() {
        return Err("对齐不是 2 的幂".to_owned());
    }
    value
        .checked_add(align - 1)
        .map(|sum| sum & !(align - 1))
        .ok_or_else(|| "对齐溢出".to_owned())
}

fn align_down(value: u64, align: u64) -> u64 {
    value & !(align - 1)
}
