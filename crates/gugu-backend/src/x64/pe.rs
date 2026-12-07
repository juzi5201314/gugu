//! Windows PE32+ 可执行镜像。
//!
//! 不链接 CRT，不扫描 syscall 号，也不搜索宿主 DLL。导入表只含登记的
//! `kernel32.dll` 与 `ntdll.dll`。绝对地址进入 `IMAGE_REL_BASED_DIR64`；
//! PC 相对在写出前修完。rt0 在调用前留出 32 字节 shadow space。

use super::codegen::{BlobRelocation, BlobRelocationKind, X64World};
use super::fast_key::{FastSymMap, FastSymSet, HashMap32};
use super::fragments;
use super::inst::{RelocKind, RelocTarget};
use super::mangle;
use crate::runtime::entry;
use foldhash::{HashMap, HashSet};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::mem::offset_of;

#[path = "pe_exports.rs"]
mod exports;

pub(super) type SymbolMap<'a> = FastSymMap<Cow<'a, str>, u64>;

const IMAGE_BASE: u64 = 0x0000_0001_4000_0000;
/// 类型描述符记录的宿主 section；`Symbol::TypeDescriptor` 的地址由它派生。
const TYPE_SECTION_NAME: &str = ".gugutyp";
const SECTION_ALIGN: u64 = 4096;
const FILE_ALIGN: u64 = 512;
const DIR64: u16 = 10 << 12;
const TEXT_CHARS: u32 = 0x6000_0020;
const RDATA_CHARS: u32 = 0x4000_0040;
const DATA_CHARS: u32 = 0xC000_0040;
const RELOC_CHARS: u32 = 0x4200_0040;

const IMPORTS: &[(&str, &[&str])] = &[
    (
        "kernel32.dll",
        &[
            "ExitProcess",
            "SetConsoleCtrlHandler",
            "SetEvent",
            "GetStdHandle",
            "WriteFile",
            "GetEnvironmentStringsW",
            "FreeEnvironmentStringsW",
            "GetCommandLineW",
            "GetCurrentDirectoryW",
            "GetCurrentProcessId",
            "GetSystemDirectoryW",
            "GetSystemInfo",
            "GetSystemTimePreciseAsFileTime",
            "CreateEventW",
            "CreateThread",
            "WaitForSingleObject",
            "Sleep",
            "CloseHandle",
            "GetLastError",
            "GetCurrentThreadId",
            "GetTickCount64",
            "CreateFileW",
            "ReadFile",
            "SetFilePointerEx",
            "GetFileInformationByHandle",
            "SetEndOfFile",
            "SetFileInformationByHandle",
            "FlushFileBuffers",
            "DuplicateHandle",
            "FindFirstFileW",
            "FindNextFileW",
            "FindClose",
            "CreateDirectoryW",
            "DeleteFileW",
            "RemoveDirectoryW",
            "MoveFileExW",
            "CreateHardLinkW",
            "CreateSymbolicLinkW",
            "DeviceIoControl",
            "GetFinalPathNameByHandleW",
        ],
    ),
    (
        "ntdll.dll",
        &[
            "NtTerminateProcess",
            "NtAllocateVirtualMemory",
            "NtFreeVirtualMemory",
        ],
    ),
];

/// 写出的 Windows 镜像。Linux 调用方使用 [`PeImage::absent`]。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PeImage {
    pub bytes: Vec<u8>,
    pub kind: String,
    pub entry_rva: u32,
    pub reloc_count: u32,
    pub import_dlls: u32,
    pub fingerprint: [u8; 32],
}

impl PeImage {
    pub fn absent() -> Self {
        Self {
            bytes: Vec::new(),
            kind: String::new(),
            entry_rva: 0,
            reloc_count: 0,
            import_dlls: 0,
            fingerprint: [0; 32],
        }
    }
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

/// 写出前可见的重定位种类。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RelocKindCode {
    PcRel32,
    Abs64,
    Rva32,
    #[allow(dead_code)]
    Unknown(u8),
}

/// 链接请求。`dll` 为真时写出 `cdylib`。
#[derive(Clone, Debug)]
pub struct PeRequest {
    pub entry: String,
    pub cage_bytes: u64,
    pub symbols: Vec<ObjectSymbol>,
    pub readonly: Vec<(String, Vec<u8>)>,
    /// 常量数据块 `(符号名, 字节)`：进 `.rdata` 并按符号登记，不作为节名（节名限 8 字节）。
    pub constants: Vec<(String, Vec<u8>)>,
    pub dll: bool,
    pub imports: Vec<crate::NativeImport>,
    /// 已绑定 glue 的 mangled 符号名；这些名字缺失定义时按 `E0062` 语义失败。
    pub bound_glues: std::collections::BTreeSet<String>,
    /// 类型描述符符号 → `.gugutyp` 内偏移；这些符号的地址由 type section 派生。
    pub type_descriptors: std::collections::BTreeMap<String, u64>,
    /// 静态存储块：符号名 → 块字节数（`initialized` 字 + 值槽），按符号名升序。
    pub globals: std::collections::BTreeMap<String, u64>,
    /// 只读 blob 内待回填的符号引用；`kind` 决定写 RVA 还是重定位后虚拟地址。
    pub blob_relocations: Vec<BlobRelocation>,
}

struct Section<'a> {
    name: String,
    bytes: Cow<'a, [u8]>,
    characteristics: u32,
    rva: u64,
    raw: u64,
}

struct RipSite {
    at: usize,
    target: String,
}

enum ExtraCodeItem {
    Export(usize),
    Registered(usize),
}

/// 链接一个已编码片段世界（零拷贝借用路径，直接从 `X64World` 布局并修补 PE32+ 镜像）。
pub fn link_world(
    world: &X64World,
    types: &[u8],
    meta: &[u8],
    native_link: &crate::NativeLink,
) -> Result<PeImage, String> {
    let (type_records_off, type_names_off) = world.type_pool_offsets(types)?;
    let registered = fragments::registered_fragments_ref(world.target);
    let required_mask = world.fs_native_mask;
    let mut active_registered: Vec<(Cow<'static, str>, &fragments::FragmentBlob)> =
        Vec::with_capacity(registered.len());
    let mut need_bcrypt = world.has_bcrypt_iat;
    for export in &world.native_exports {
        if !need_bcrypt {
            need_bcrypt = export.relocations.iter().any(|reloc| {
                matches!(
                    &reloc.target,
                    RelocTarget::Lir(crate::lir::body::Symbol::External { name, .. })
                        if name == "__gugu_iat_BCryptGenRandom"
                )
            });
        }
    }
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
            if !need_bcrypt
                && matches!(
                    &reloc.target,
                    RelocTarget::Lir(crate::lir::body::Symbol::External { name, .. })
                        if name == "__gugu_iat_BCryptGenRandom"
                )
            {
                need_bcrypt = true;
            }
        }
        let name = match blob.domain {
            fragments::FragmentDomain::Runtime => Cow::Borrowed(mangle::runtime_cached(first.glue)),
            fragments::FragmentDomain::Glue => Cow::Owned(blob.domain.mangle(first.glue)),
        };
        active_registered.push((name, blob));
    }

    let imports = imports_from(&native_link.imports, need_bcrypt)?;
    let iat_map = build_iat_map(&imports);
    archive_ready()?;

    let estimated = world.fragments.len()
        + world.native_exports.len()
        + active_registered.len()
        + world.constants.len()
        + world.globals.len()
        + 64;
    let rt0_start_name = mangle::runtime_cached("rt0_start");
    let rt0_start_bound = world.glues().is_bound_symbol(rt0_start_name);
    let (mut text, mut defined, mut sites) = assemble_prefix(rt0_start_bound, estimated)?;
    let mut defined_instances: HashMap32<u64> =
        HashMap32::with_capacity_and_hasher(world.fragments.len(), Default::default());

    for crate::NativeImport {
        name: symbol, kind, ..
    } in &native_link.imports
    {
        if *kind != crate::NativeImportKind::Function {
            continue;
        }
        if defined.contains_key(symbol.as_str()) {
            return Err(format!("导入符号 {symbol} 与镜像保留符号重名"));
        }
        defined.insert(Cow::Borrowed(symbol.as_str()), text.len() as u64);
        sites.push(rip(
            &mut text,
            &[0xff, 0x25],
            &format!("__gugu_iat_{symbol}"),
        ));
    }

    // O(N) 归并布局：直接归并已排序的 `world.sorted_fragment_order` 与少量 export/登记片段。
    let export_sym_names: Vec<String> = world
        .native_exports
        .iter()
        .map(|export| format!("~gugu_export_{}", export.name))
        .collect();
    let mut extras: Vec<(&str, ExtraCodeItem)> =
        Vec::with_capacity(export_sym_names.len() + active_registered.len());
    for (idx, name) in export_sym_names.iter().enumerate() {
        extras.push((name.as_str(), ExtraCodeItem::Export(idx)));
    }
    for (idx, (name, _)) in active_registered.iter().enumerate() {
        extras.push((name.as_ref(), ExtraCodeItem::Registered(idx)));
    }
    extras.sort_unstable_by(|left, right| left.0.cmp(right.0));

    let fragment_off = align_up(text.len() as u64, 16)?;
    pad_to(&mut text, fragment_off as usize);
    let mut frag_offs = vec![0_u64; world.fragments.len()];
    let mut export_offs = vec![0_u64; world.native_exports.len()];
    let mut reg_offs = vec![0_u64; active_registered.len()];
    let mut rva_cursor = 0_u64;
    let mut fi = 0_usize;
    let mut ei = 0_usize;
    let frag_order = &world.sorted_fragment_order;
    while fi < frag_order.len() || ei < extras.len() {
        let take_frag = if fi < frag_order.len() && ei < extras.len() {
            world.fragments[frag_order[fi] as usize].symbol.as_str() <= extras[ei].0
        } else {
            fi < frag_order.len()
        };
        rva_cursor = align_up(rva_cursor, 16)?;
        let off = fragment_off + rva_cursor;
        if take_frag {
            let frag_idx = frag_order[fi] as usize;
            fi += 1;
            let fragment = &world.fragments[frag_idx];
            if defined
                .insert(Cow::Borrowed(fragment.symbol.as_str()), off)
                .is_some()
            {
                return Err(format!("符号 {} 重复定义", fragment.symbol));
            }
            defined_instances.insert(fragment.instance, off);
            if !world.fragment_facts[frag_idx].is_instance_symbol {
                let alias = mangle::mangle_instance(&fragment.instance);
                if defined.insert(Cow::Owned(alias.clone()), off).is_some() {
                    return Err(format!("符号 {alias} 重复定义"));
                }
            }
            frag_offs[frag_idx] = off;
            rva_cursor = rva_cursor.saturating_add((fragment.bytes.len() as u64).max(1));
        } else {
            let (name, item) = &extras[ei];
            ei += 1;
            match *item {
                ExtraCodeItem::Export(idx) => {
                    let export = &world.native_exports[idx];
                    if defined.insert(Cow::Borrowed(*name), off).is_some() {
                        return Err(format!("符号 {name} 重复定义"));
                    }
                    if defined
                        .insert(Cow::Borrowed(export.name.as_str()), off)
                        .is_some()
                    {
                        return Err(format!("符号 {} 重复定义", export.name));
                    }
                    export_offs[idx] = off;
                    rva_cursor = rva_cursor.saturating_add((export.bytes.len() as u64).max(1));
                }
                ExtraCodeItem::Registered(idx) => {
                    let (_, blob) = active_registered[idx];
                    if defined.insert(Cow::Borrowed(*name), off).is_some() {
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
                        defined.insert(alias, off + u64::from(entry.offset));
                    }
                    reg_offs[idx] = off;
                    rva_cursor = rva_cursor.saturating_add((blob.bytes.len() as u64).max(1));
                }
            }
        }
    }
    pad_to(&mut text, (fragment_off + rva_cursor) as usize);
    let Some(&entry_off) = defined.get(world.entry_symbol.as_str()) else {
        return Err(format!("入口符号 {} 不存在", world.entry_symbol));
    };
    defined.insert(Cow::Borrowed("__gugu_user_entry"), entry_off);

    // 零拷贝借用只读命名节（仅在被 blob_relocations 回填时按需写时复制）。
    let mut named_inputs: [(&str, &[u8]); 5] = [
        (
            world.metadata.stackmap_name.as_str(),
            world.metadata.stackmap_section.as_slice(),
        ),
        (
            world.metadata.unwind_name.as_str(),
            world.metadata.unwind_section.as_slice(),
        ),
        (
            world.metadata.source_name.as_str(),
            world.metadata.source_section.as_slice(),
        ),
        (".gugutyp", types),
        (".ggmeta", meta),
    ];
    named_inputs.sort_by(|left, right| left.0.cmp(right.0));
    let mut named = Vec::with_capacity(5);
    for (name, bytes) in named_inputs {
        if name.len() > 8 {
            return Err(format!("节名 {name} 超过 8 字节"));
        }
        if bytes.is_empty() {
            continue;
        }
        named.push(Section {
            name: name.to_owned(),
            bytes: Cow::Borrowed(bytes),
            characteristics: RDATA_CHARS,
            rva: 0,
            raw: 0,
        });
    }

    let mut rdata = Vec::new();
    let mut rdata_at: SymbolMap<'_> = SymbolMap::default();
    let import_at = append_imports(&mut rdata, &imports)?;
    append_standins(&mut rdata, &mut rdata_at)?;

    let mut const_offs: Vec<u64> = Vec::with_capacity(world.constants.len());
    for (_, bytes) in &world.constants {
        let offset = align_up(
            u64::try_from(rdata.len()).map_err(|_| "常量偏移溢出".to_owned())?,
            16,
        )?;
        let offset_usize = usize::try_from(offset).map_err(|_| "常量偏移超出宿主".to_owned())?;
        rdata.resize(offset_usize, 0);
        rdata.extend_from_slice(bytes);
        const_offs.push(offset);
    }
    let mut export_unwind_entries: Vec<(String, u64)> =
        Vec::with_capacity(world.native_exports.len());
    for export in &world.native_exports {
        let offset = align_up(
            u64::try_from(rdata.len()).map_err(|_| "常量偏移溢出".to_owned())?,
            16,
        )?;
        let offset_usize = usize::try_from(offset).map_err(|_| "常量偏移超出宿主".to_owned())?;
        rdata.resize(offset_usize, 0);
        rdata.extend_from_slice(&export.unwind);
        export_unwind_entries.push((format!("~gugu_unwind_{}", export.name), offset));
    }

    let (mut data, reserved) = data_with_reserved_iter(
        iat_template(&imports),
        world.globals.len(),
        world.globals.iter().map(|(k, v)| (k.as_str(), *v)),
    )?;
    let cage = crate::runtime::cage_control::CageControlRecord::boot_bytes(world.cage_bytes);
    let at = reserved.cage as usize;
    data[at..at + cage.len()].copy_from_slice(&cage);

    let mut sections = Vec::with_capacity(named.len() + 6);
    sections.push(section(".text", text, TEXT_CHARS));
    sections.append(&mut named);
    sections.push(section(".rdata", rdata, RDATA_CHARS));
    sections.push(section(".data", data, DATA_CHARS));
    sections.push(section(".pdata", Vec::new(), RDATA_CHARS));
    sections.push(section(".reloc", Vec::new(), RELOC_CHARS));
    sections.push(section(".edata", Vec::new(), RDATA_CHARS));
    assign_rvas(&mut sections)?;
    let text_rva = rva_of(&sections, ".text")?;
    let fragment_rva = text_rva + fragment_off;
    fill_pdata(&mut sections, fragment_rva)?;
    assign_rvas(&mut sections)?;
    let rdata_rva = rva_of(&sections, ".rdata")?;
    let data_rva = rva_of(&sections, ".data")?;

    let mut const_rvas: Vec<u64> = Vec::with_capacity(world.constants.len());
    for ((name, _), &offset) in world.constants.iter().zip(&const_offs) {
        let rva = rdata_rva + offset;
        const_rvas.push(rva);
        defined.insert(Cow::Borrowed(name.as_str()), rva);
        rdata_at.insert(Cow::Borrowed(name.as_str()), offset);
    }
    for (name, offset) in &export_unwind_entries {
        defined.insert(Cow::Borrowed(name.as_str()), rdata_rva + *offset);
        rdata_at.insert(Cow::Borrowed(name.as_str()), *offset);
    }

    let mut sorted_exports: Vec<(&str, usize)> = world
        .native_exports
        .iter()
        .map(|export| (export.name.as_str(), export.bytes.len()))
        .collect();
    sorted_exports.sort_unstable_by_key(|(name, _)| *name);
    exports::unwind_from(&sorted_exports, &mut sections, &defined, text_rva)?;

    let cage_control_rva = data_rva + reserved.cage;
    defined.insert(Cow::Borrowed("__gugu_cage_control"), cage_control_rva);
    defined.insert(
        Cow::Borrowed("__gugu_initial_slot"),
        data_rva + reserved.slot,
    );
    defined.insert(
        Cow::Borrowed("__gugu_runtime_state"),
        data_rva + reserved.state,
    );
    defined.insert(
        Cow::Borrowed("__gugu_callback_control"),
        data_rva + reserved.state + entry::state::CALLBACK,
    );
    let mailbox = mangle::runtime_cached("morestack_mailbox");
    defined.insert(Cow::Borrowed(mailbox), data_rva + reserved.state);
    defined.insert(
        Cow::Borrowed("__gugu_rt0_payload"),
        data_rva + reserved.payload,
    );
    let mut global_rvas = Vec::with_capacity(reserved.blocks.len());
    for (name, offset) in reserved.blocks {
        let rva = data_rva + offset;
        global_rvas.push(rva);
        if defined.insert(name.clone(), rva).is_some() {
            return Err(format!("静态块 {name} 与已有符号重名"));
        }
    }
    defined.insert(Cow::Borrowed("__gugu_fragments_base"), fragment_rva);

    let mut readonly_names: Vec<String> = Vec::new();
    for sec in &sections {
        if matches!(
            sec.name.as_str(),
            ".text" | ".rdata" | ".data" | ".pdata" | ".reloc" | ".edata"
        ) || sec.bytes.is_empty()
        {
            continue;
        }
        readonly_names.push(sec.name.clone());
    }
    for name in &readonly_names {
        let rva = rva_of(&sections, name)?;
        if defined.insert(Cow::Owned(name.clone()), rva).is_some() {
            return Err(format!("只读 blob {name} 与已有符号重名"));
        }
    }

    let has_type_symbols = !world.type_descriptors.is_empty()
        || type_records_off.is_some()
        || type_names_off.is_some();
    let type_section_rva = if has_type_symbols {
        rva_of(&sections, TYPE_SECTION_NAME)?
    } else {
        0
    };
    let blob_abs64 = apply_world_blob_relocations(
        world,
        type_section_rva,
        type_records_off,
        type_names_off,
        &export_unwind_entries,
        &readonly_names,
        &mut sections,
        &defined,
    )?;
    fill_imports(&mut sections, rdata_rva, data_rva, import_at, &imports)?;
    patch_rip(
        &mut sections,
        text_rva,
        rdata_rva,
        data_rva,
        &defined,
        &rdata_at,
        &sites,
        &iat_map,
    )?;

    let mut abs64 = patch_world_fragments(
        world,
        &frag_offs,
        &export_sym_names,
        &export_offs,
        &active_registered,
        &reg_offs,
        &mut sections,
        text_rva,
        data_rva,
        type_section_rva,
        type_records_off,
        type_names_off,
        cage_control_rva,
        &defined,
        &defined_instances,
        &const_rvas,
        &global_rvas,
        &export_unwind_entries,
        &iat_map,
    )?;
    abs64.extend(blob_abs64);
    let reloc = reloc_bytes(&abs64)?;
    if let Some(sec) = sections.iter_mut().find(|item| item.name == ".reloc") {
        sec.bytes = Cow::Owned(reloc);
    }
    assign_rvas(&mut sections)?;
    let text_rva = rva_of(&sections, ".text")?;
    let rdata_rva = rva_of(&sections, ".rdata")?;
    let data_rva = rva_of(&sections, ".data")?;
    fill_entry_from(
        &mut sections,
        world.entry_symbol.as_str(),
        rt0_start_bound,
        &defined,
        &rdata_at,
        rdata_rva,
        data_rva,
    )?;
    let export_rva = rva_of(&sections, ".edata")?;
    *section_bytes(&mut sections, ".edata")? =
        exports::directory_from(&sorted_exports, &defined, export_rva, text_rva)?;
    let bytes = write_image_from(false, &sections, import_at, &imports)?;
    let fp = fingerprint(&bytes);
    Ok(PeImage {
        bytes,
        kind: "exe".to_owned(),
        entry_rva: u32::try_from(text_rva).map_err(|_| "入口 RVA 超出 u32".to_owned())?,
        reloc_count: u32::try_from(abs64.len()).unwrap_or(u32::MAX),
        import_dlls: imports.len() as u32,
        fingerprint: fp,
    })
}

/// 把代码和逻辑节收成 PE32+。
pub fn link(request: &PeRequest) -> Result<PeImage, String> {
    let named = named_sections(request)?;
    link_inner_with_sections(request, named).map(|(image, _)| image)
}

/// 与 [`link`] 相同，但一并返回符号 RVA 目录；测试据此断言参数块与保留区契约。
#[cfg(any(test, feature = "test-support"))]
pub fn link_with_layout(request: &PeRequest) -> Result<(PeImage, BTreeMap<String, u64>), String> {
    let named = named_sections(request)?;
    let (image, defined) = link_inner_with_sections(request, named)?;
    let map = defined
        .into_iter()
        .map(|(k, v)| (k.into_owned(), v))
        .collect();
    Ok((image, map))
}

type Imports<'a> = Vec<(&'a str, Vec<&'a str>)>;

/// `.text` 字节、已定义符号偏移与待修补的 RIP 相对站点。
type TextSection<'a> = (Vec<u8>, SymbolMap<'a>, Vec<RipSite>);

fn imports_for(request: &PeRequest) -> Result<Imports<'_>, String> {
    let need_bcrypt = request
        .symbols
        .iter()
        .flat_map(|symbol| &symbol.relocs)
        .any(|relocation| relocation.target == "__gugu_iat_BCryptGenRandom");
    imports_from(&request.imports, need_bcrypt)
}

fn imports_from(
    extra_imports: &[crate::NativeImport],
    need_bcrypt: bool,
) -> Result<Imports<'_>, String> {
    let mut imports: Imports<'_> = IMPORTS
        .iter()
        .map(|(library, symbols)| (*library, symbols.to_vec()))
        .collect();
    if need_bcrypt {
        imports.push(("bcrypt.dll", vec!["BCryptGenRandom"]));
    }
    let mut names: HashMap<&str, &str> = imports
        .iter()
        .flat_map(|(library, symbols)| symbols.iter().map(move |symbol| (*symbol, *library)))
        .collect();
    for crate::NativeImport {
        library,
        name: symbol,
        kind,
    } in extra_imports
    {
        if library.is_empty()
            || symbol.is_empty()
            || library.contains('\0')
            || symbol.contains('\0')
        {
            return Err("动态导入名为空或包含 NUL".into());
        }
        // Library 导入只登记 DLL 依赖：进导入目录但不产符号与 IAT 表项。
        if *kind == crate::NativeImportKind::Library {
            if !imports
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case(library))
            {
                imports.push((library, Vec::new()));
            }
            continue;
        }
        if let Some(previous) = names.get(symbol.as_str()) {
            if previous.eq_ignore_ascii_case(library) && *kind == crate::NativeImportKind::Function
            {
                continue;
            }
            return Err(format!(
                "动态符号 {symbol} 同时来自 {previous} 和 {library}"
            ));
        }
        names.insert(symbol, library);
        if let Some((_, symbols)) = imports
            .iter_mut()
            .find(|(name, _)| name.eq_ignore_ascii_case(library))
        {
            symbols.push(symbol);
        } else {
            imports.push((library, vec![symbol]));
        }
    }
    Ok(imports)
}

fn build_iat_map<'a>(imports: &Imports<'a>) -> HashMap<&'a str, u64> {
    let mut map: HashMap<&'a str, u64> = HashMap::default();
    let mut cursor = 0_u64;
    for (_, symbols) in imports {
        for &item in symbols {
            map.entry(item).or_insert(cursor);
            cursor += 8;
        }
        cursor += 8;
    }
    map
}

fn link_inner_with_sections<'a>(
    request: &'a PeRequest,
    mut named: Vec<Section<'static>>,
) -> Result<(PeImage, SymbolMap<'a>), String> {
    let imports = imports_for(request)?;
    let iat_map = build_iat_map(&imports);
    archive_ready()?;
    let estimated = request.symbols.len() + request.constants.len() + request.globals.len() + 64;
    let (mut text, mut defined, mut sites) = assemble_prefix(
        request
            .bound_glues
            .contains(mangle::runtime_cached("rt0_start")),
        estimated,
    )?;
    for crate::NativeImport {
        name: symbol, kind, ..
    } in &request.imports
    {
        if *kind != crate::NativeImportKind::Function {
            continue;
        }
        if defined.contains_key(symbol.as_str()) {
            return Err(format!("导入符号 {symbol} 与镜像保留符号重名"));
        }
        defined.insert(Cow::Borrowed(symbol.as_str()), text.len() as u64);
        sites.push(rip(
            &mut text,
            &[0xff, 0x25],
            &format!("__gugu_iat_{symbol}"),
        ));
    }
    let fragment_off = place_fragments(request, &mut text, &mut defined)?;
    if !defined.contains_key(request.entry.as_str()) {
        return Err(format!("入口符号 {} 不存在", request.entry));
    }
    let mut rdata = Vec::new();
    let mut rdata_at: SymbolMap<'a> = SymbolMap::default();
    let import_at = append_imports(&mut rdata, &imports)?;
    append_standins(&mut rdata, &mut rdata_at)?;
    // 常量数据块：追加到 `.rdata` 并按符号登记（符号名不受节名 8 字节限制）。
    let mut const_at: Vec<(&'a str, u64)> = Vec::with_capacity(request.constants.len());
    for (name, bytes) in &request.constants {
        let offset = align_up(
            u64::try_from(rdata.len()).map_err(|_| "常量偏移溢出".to_owned())?,
            16,
        )?;
        let offset = usize::try_from(offset).map_err(|_| "常量偏移超出宿主".to_owned())?;
        rdata.resize(offset, 0);
        rdata.extend_from_slice(bytes);
        const_at.push((name.as_str(), offset as u64));
    }
    let (mut data, reserved) = data_with_reserved(iat_template(&imports), &request.globals)?;
    let cage = crate::runtime::cage_control::CageControlRecord::boot_bytes(request.cage_bytes);
    let at = reserved.cage as usize;
    data[at..at + cage.len()].copy_from_slice(&cage);
    let mut sections = Vec::with_capacity(named.len() + 6);
    sections.push(section(".text", text, TEXT_CHARS));
    sections.append(&mut named);
    sections.push(section(".rdata", rdata, RDATA_CHARS));
    sections.push(section(".data", data, DATA_CHARS));
    sections.push(section(".pdata", Vec::new(), RDATA_CHARS));
    sections.push(section(".reloc", Vec::new(), RELOC_CHARS));
    sections.push(section(".edata", Vec::new(), RDATA_CHARS));
    assign_rvas(&mut sections)?;
    let text_rva = rva_of(&sections, ".text")?;
    let fragment_rva = text_rva + fragment_off;
    // unwind 转换会改变 .xdata 尺寸；先完成所有前置节，再发布常量、IAT 与可写静态块 RVA。
    fill_pdata(&mut sections, fragment_rva)?;
    assign_rvas(&mut sections)?;
    let rdata_rva = rva_of(&sections, ".rdata")?;
    let data_rva = rva_of(&sections, ".data")?;
    for &(name, offset) in &const_at {
        defined.insert(Cow::Borrowed(name), rdata_rva + offset);
        rdata_at.insert(Cow::Borrowed(name), offset);
    }
    exports::unwind(request, &mut sections, &defined, text_rva)?;
    // 保留可写区在 `.data` 内，紧随 IAT；地址按 RVA 登记，供参数块与重定位使用。
    defined.insert(
        Cow::Borrowed("__gugu_cage_control"),
        data_rva + reserved.cage,
    );
    defined.insert(
        Cow::Borrowed("__gugu_initial_slot"),
        data_rva + reserved.slot,
    );
    defined.insert(
        Cow::Borrowed("__gugu_runtime_state"),
        data_rva + reserved.state,
    );
    defined.insert(
        Cow::Borrowed("__gugu_callback_control"),
        data_rva + reserved.state + entry::state::CALLBACK,
    );
    // mailbox 是 runtime 状态区首部的别名：morestack 与返回哨兵片段都按这个符号打补丁。
    defined.insert(
        Cow::Borrowed(mangle::runtime_cached("morestack_mailbox")),
        data_rva + reserved.state,
    );
    defined.insert(
        Cow::Borrowed("__gugu_rt0_payload"),
        data_rva + reserved.payload,
    );
    // 静态块与 ELF 同构：符号地址指向块首，值槽在 +8。
    for (name, offset) in reserved.blocks {
        if defined.insert(name.clone(), data_rva + offset).is_some() {
            return Err(format!("静态块 {name} 与已有符号重名"));
        }
    }
    defined.insert(Cow::Borrowed("__gugu_fragments_base"), fragment_rva);
    // 独立命名只读节本身也是可重定位 blob 目标；节名就是符号名。
    let mut readonly_names: Vec<String> = Vec::new();
    for section in &sections {
        if matches!(
            section.name.as_str(),
            ".text" | ".rdata" | ".data" | ".pdata" | ".reloc" | ".edata"
        ) || section.bytes.is_empty()
        {
            continue;
        }
        readonly_names.push(section.name.clone());
    }
    for name in &readonly_names {
        let rva = rva_of(&sections, name)?;
        if defined.insert(Cow::Owned(name.clone()), rva).is_some() {
            return Err(format!("只读 blob {name} 与已有符号重名"));
        }
    }
    let blob_abs64 = apply_blob_relocations(request, &readonly_names, &mut sections, &defined)?;
    fill_imports(&mut sections, rdata_rva, data_rva, import_at, &imports)?;
    patch_rip(
        &mut sections,
        text_rva,
        rdata_rva,
        data_rva,
        &defined,
        &rdata_at,
        &sites,
        &iat_map,
    )?;
    let mut abs64 = patch_fragments(
        request,
        &mut sections,
        text_rva,
        data_rva,
        &defined,
        &iat_map,
    )?;
    abs64.extend(blob_abs64);
    let reloc = reloc_bytes(&abs64)?;
    if let Some(section) = sections.iter_mut().find(|item| item.name == ".reloc") {
        section.bytes = Cow::Owned(reloc);
    }
    assign_rvas(&mut sections)?;
    let text_rva = rva_of(&sections, ".text")?;
    let rdata_rva = rva_of(&sections, ".rdata")?;
    let data_rva = rva_of(&sections, ".data")?;
    fill_entry(
        &mut sections,
        request,
        &defined,
        &rdata_at,
        rdata_rva,
        data_rva,
    )?;
    let export_rva = rva_of(&sections, ".edata")?;
    *section_bytes(&mut sections, ".edata")? =
        exports::directory(request, &defined, export_rva, text_rva)?;
    let bytes = write_image(request, &sections, import_at, &imports)?;
    let fp = fingerprint(&bytes);
    let image = PeImage {
        bytes,
        kind: if request.dll {
            "cdylib".to_owned()
        } else {
            "exe".to_owned()
        },
        entry_rva: u32::try_from(text_rva).map_err(|_| "入口 RVA 超出 u32".to_owned())?,
        reloc_count: u32::try_from(abs64.len()).unwrap_or(u32::MAX),
        import_dlls: imports.len() as u32,
        fingerprint: fp,
    };
    Ok((image, defined))
}

fn section(name: &str, bytes: Vec<u8>, characteristics: u32) -> Section<'static> {
    Section {
        name: name.to_owned(),
        bytes: Cow::Owned(bytes),
        characteristics,
        rva: 0,
        raw: 0,
    }
}

fn assemble_prefix<'a>(
    runtime_entry: bool,
    estimated_symbols: usize,
) -> Result<TextSection<'a>, String> {
    let mut text = Vec::new();
    let mut defined: SymbolMap<'a> =
        SymbolMap::with_capacity_and_hasher(estimated_symbols, Default::default());
    let mut sites = Vec::new();
    defined.insert(Cow::Borrowed("_start"), 0);
    defined.insert(Cow::Borrowed("__gugu_image_base"), 0);
    text.extend_from_slice(&[0x48, 0x83, 0xec, 0x28]);
    sites.push(rip(&mut text, &[0x4c, 0x8d, 0x35], "__gugu_initial_slot"));
    sites.push(rip(&mut text, &[0x4c, 0x8d, 0x3d], "__gugu_processor"));
    sites.push(rip(&mut text, &[0x48, 0x8d, 0x0d], "__gugu_handler"));
    text.extend_from_slice(&[0xba, 0x01, 0x00, 0x00, 0x00]);
    sites.push(rip(
        &mut text,
        &[0xff, 0x15],
        "__gugu_iat_SetConsoleCtrlHandler",
    ));
    if runtime_entry {
        sites.push(rip(&mut text, &[0x48, 0x8d, 0x05], "__gugu_rt0_params"));
        sites.push(rip(&mut text, &[0x48, 0x8d, 0x1d], "__gugu_image_base"));
        // Windows rt0 没有可移植的 envp 参数；通过 Kernel32 获取 UTF-16 环境块，写入
        // native boot_environment，runtime 入口返回后立即释放副本。
        text.extend_from_slice(&[0x48, 0x89, 0xc6]);
        sites.push(rip(
            &mut text,
            &[0xff, 0x15],
            "__gugu_iat_GetEnvironmentStringsW",
        ));
        text.extend_from_slice(&[0x49, 0x89, 0xc4]);
        text.extend_from_slice(&[0x48, 0x8b, 0x56, 0x48, 0x48, 0x01, 0xda]);
        text.extend_from_slice(&[0x49, 0x83, 0xcc, 0x01]);
        text.extend_from_slice(&[0x4c, 0x89, 0xa2, 0x78, 0x00, 0x00, 0x00]);
        sites.push(rip(&mut text, &[0xff, 0x15], "__gugu_iat_GetCommandLineW"));
        text.extend_from_slice(&[0x48, 0x8b, 0x56, 0x48, 0x48, 0x01, 0xda]);
        text.extend_from_slice(&[0x48, 0x89, 0x82, 0x88, 0x00, 0x00, 0x00]);
        text.extend_from_slice(&[0x48, 0x89, 0xf0]);
        sites.push(rip(&mut text, &[0xe8], mangle::runtime_cached("rt0_start")));
        text.extend_from_slice(&[0x49, 0x89, 0xc5]);
        // bit 0 仅标记启动环境编码；释放必须使用 GetEnvironmentStringsW 返回的原始指针。
        text.extend_from_slice(&[0x49, 0x83, 0xe4, 0xfe]);
        text.extend_from_slice(&[0x4d, 0x85, 0xe4]);
        let free_branch = text.len();
        text.extend_from_slice(&[0x74, 0x00]);
        text.extend_from_slice(&[0x4c, 0x89, 0xe1]);
        sites.push(rip(
            &mut text,
            &[0xff, 0x15],
            "__gugu_iat_FreeEnvironmentStringsW",
        ));
        let free_target = text.len();
        text[free_branch + 1] =
            u8::try_from(free_target - (free_branch + 2)).expect("环境释放跳转适配");
        text.extend_from_slice(&[0x4c, 0x89, 0xe8]);
        text.extend_from_slice(&[0x48, 0x89, 0xc1]); // 返回值 -> ExitProcess 参数 rcx。
    } else {
        sites.push(rip(&mut text, &[0x48, 0x8d, 0x05], "__gugu_user_entry"));
        text.extend_from_slice(&[0xff, 0xd0, 0x31, 0xc9]);
    }
    sites.push(rip(&mut text, &[0xff, 0x15], "__gugu_iat_ExitProcess"));
    text.push(0xcc);
    let handler = text.len() as u64;
    defined.insert(Cow::Borrowed("__gugu_handler"), handler);
    text.extend_from_slice(&[
        0x48, 0x83, 0xec, 0x28, 0x48, 0xc7, 0xc1, 0xff, 0xff, 0xff, 0xff,
    ]);
    text.extend_from_slice(&[0xba, 0x01, 0x00, 0x00, 0x00]);
    sites.push(rip(
        &mut text,
        &[0xff, 0x15],
        "__gugu_iat_NtTerminateProcess",
    ));
    text.push(0xcc);
    defined.insert(Cow::Borrowed("__gugu_cold_trap"), text.len() as u64);
    text.extend_from_slice(&[0x0f, 0x0b]);
    defined.insert(Cow::Borrowed("__gugu_rt0_params"), text.len() as u64);
    text.extend(std::iter::repeat_n(
        0,
        usize::try_from(crate::runtime::entry::rt0_params::BYTES).expect("参数块字节数"),
    ));
    defined.insert(Cow::Borrowed("__gugu_stub_ret"), text.len() as u64);
    text.push(0xc3);
    defined.insert(Cow::Borrowed("__gugu_stub_abort"), text.len() as u64);
    text.extend_from_slice(&[0xb9, 0x01, 0x00, 0x00, 0x00, 0x48, 0x83, 0xec, 0x28]);
    sites.push(rip(&mut text, &[0xff, 0x15], "__gugu_iat_ExitProcess"));
    text.push(0xcc);
    Ok((text, defined, sites))
}

fn rip(text: &mut Vec<u8>, opcode: &[u8], target: &str) -> RipSite {
    text.extend_from_slice(opcode);
    let at = text.len();
    text.extend_from_slice(&[0; 4]);
    RipSite {
        at,
        target: target.to_owned(),
    }
}

fn place_fragments<'a>(
    request: &'a PeRequest,
    text: &mut Vec<u8>,
    defined: &mut SymbolMap<'a>,
) -> Result<u64, String> {
    let mut order: Vec<usize> = (0..request.symbols.len()).collect();
    order.sort_unstable_by(|&left, &right| {
        request.symbols[left].name.cmp(&request.symbols[right].name)
    });
    let cursor = align_up(text.len() as u64, 16)?;
    pad_to(text, cursor as usize);
    let fragment_off = cursor;
    let mut rva_cursor = 0_u64;
    for index in order {
        rva_cursor = align_up(rva_cursor, 16)?;
        let symbol = &request.symbols[index];
        if defined.contains_key(symbol.name.as_str()) {
            return Err(format!("符号 {} 重复定义", symbol.name));
        }
        defined.insert(
            Cow::Borrowed(symbol.name.as_str()),
            fragment_off + rva_cursor,
        );
        for (alias, offset) in &symbol.aliases {
            if defined
                .insert(
                    Cow::Borrowed(alias.as_str()),
                    fragment_off + rva_cursor + u64::from(*offset),
                )
                .is_some()
            {
                return Err(format!("符号 {alias} 重复定义"));
            }
        }
        let span = (symbol.bytes.len() as u64).max(1);
        rva_cursor = rva_cursor.saturating_add(span);
    }
    pad_to(text, (fragment_off + rva_cursor) as usize);
    if let Some(entry) = defined.get(request.entry.as_str()).copied() {
        defined.insert(Cow::Borrowed("__gugu_user_entry"), entry);
    }
    Ok(fragment_off)
}

fn take_named_sections(
    readonly: &mut Vec<(String, Vec<u8>)>,
) -> Result<Vec<Section<'static>>, String> {
    let mut blobs = std::mem::take(readonly);
    blobs.sort_by(|left, right| left.0.cmp(&right.0));
    let mut sections = Vec::with_capacity(blobs.len());
    for (name, bytes) in blobs {
        if name.len() > 8 {
            return Err(format!("节名 {name} 超过 8 字节"));
        }
        if bytes.is_empty() {
            continue;
        }
        sections.push(Section {
            name,
            bytes: Cow::Owned(bytes),
            characteristics: RDATA_CHARS,
            rva: 0,
            raw: 0,
        });
    }
    Ok(sections)
}

fn named_sections(request: &PeRequest) -> Result<Vec<Section<'static>>, String> {
    let mut blobs = request.readonly.clone();
    take_named_sections(&mut blobs)
}

fn import_hint_bytes(imports: &Imports<'_>) -> usize {
    let mut bytes: usize = 0;
    for (dll, symbols) in imports {
        bytes += dll.len() + 1;
        for symbol in symbols {
            bytes = bytes.next_multiple_of(2) + 2 + symbol.len() + 1;
        }
    }
    bytes
}

fn append_imports(rdata: &mut Vec<u8>, imports: &Imports<'_>) -> Result<usize, String> {
    let at = rdata.len();
    let dlls = imports.len();
    let desc = (dlls + 1) * 20;
    let mut ilt_len = 0_usize;
    for (_, symbols) in imports {
        ilt_len += (symbols.len() + 1) * 8;
    }
    let hint_len = import_hint_bytes(imports);
    rdata.resize(at + desc + ilt_len + hint_len, 0);
    Ok(at)
}

fn append_standins<'a>(rdata: &mut Vec<u8>, at: &mut SymbolMap<'a>) -> Result<(), String> {
    let limit = align_up(rdata.len() as u64, 16)?;
    pad_to(rdata, limit as usize);
    rdata.extend(std::iter::repeat_n(0xff, 128));
    at.insert(Cow::Borrowed("__gugu_stack_limit"), limit);
    let processor = align_up(rdata.len() as u64, 16)?;
    pad_to(rdata, processor as usize);
    rdata.extend(std::iter::repeat_n(0xff, 4096));
    at.insert(Cow::Borrowed("__gugu_processor"), processor);
    Ok(())
}

fn iat_template(imports: &Imports<'_>) -> Vec<u8> {
    let mut bytes = Vec::new();
    for (_, symbols) in imports {
        bytes.extend(std::iter::repeat_n(0, (symbols.len() + 1) * 8));
    }
    bytes
}

/// 保留可写区在 `.data` 内的偏移。
struct ReservedData<'a> {
    cage: u64,
    slot: u64,
    state: u64,
    payload: u64,
    /// 静态块名 → `.data` 内偏移，与 ELF 的保留区放置同构。
    blocks: Vec<(Cow<'a, str>, u64)>,
}

/// 回填只读 blob 内的符号引用。`Rva` 写镜像 RVA；`Absolute` 写 `IMAGE_BASE + RVA`
/// 并把槽登记进 `.reloc`，使 Windows 重定位后仍是可解引用的代码/数据地址。
fn apply_blob_relocations(
    request: &PeRequest,
    readonly_names: &[String],
    sections: &mut [Section<'_>],
    defined: &SymbolMap<'_>,
) -> Result<Vec<u64>, String> {
    if request.blob_relocations.is_empty() {
        return Ok(Vec::new());
    }
    let text_rva = rva_of(sections, ".text")?;
    let type_section_rva = if request.type_descriptors.is_empty() {
        0
    } else {
        rva_of(sections, TYPE_SECTION_NAME)?
    };
    let mailbox = mangle::runtime_cached("morestack_mailbox");
    let mut data_symbols: HashSet<&str> = HashSet::with_capacity_and_hasher(
        request.constants.len() + request.globals.len() + readonly_names.len() + 8,
        Default::default(),
    );
    data_symbols.extend(request.constants.iter().map(|(name, _)| name.as_str()));
    data_symbols.extend(request.globals.keys().map(String::as_str));
    data_symbols.extend(readonly_names.iter().map(String::as_str));
    data_symbols.extend([
        "__gugu_cage_control",
        "__gugu_initial_slot",
        "__gugu_runtime_state",
        "__gugu_rt0_payload",
        "__gugu_callback_control",
        mailbox,
    ]);
    let mut abs64 = Vec::new();
    for relocation in &request.blob_relocations {
        if !relocation.offset.is_multiple_of(8) {
            return Err("blob 重定位偏移未对齐到 8 字节".to_owned());
        }
        let target_rva =
            if let Some(offset) = request.type_descriptors.get(relocation.symbol.as_str()) {
                type_section_rva + offset
            } else {
                let target = *defined
                    .get(relocation.symbol.as_str())
                    .ok_or_else(|| format!("blob 重定位符号 {} 没有地址", relocation.symbol))?;
                if data_symbols.contains(relocation.symbol.as_str()) {
                    target
                } else {
                    text_rva + target
                }
            };
        let base = *defined
            .get(relocation.blob.as_str())
            .ok_or_else(|| format!("blob 重定位缺少 {} 地址", relocation.blob))?;
        let at = base
            .checked_add(relocation.offset)
            .ok_or_else(|| "blob 重定位地址溢出".to_owned())?;
        let mut patched = false;
        for section in sections.iter_mut() {
            if at < section.rva || at + 8 > section.rva + section.bytes.len() as u64 {
                continue;
            }
            let offset = usize::try_from(at - section.rva).map_err(|_| "blob 偏移超出宿主")?;
            let value = match relocation.kind {
                BlobRelocationKind::Rva => target_rva,
                BlobRelocationKind::Absolute => IMAGE_BASE.wrapping_add(target_rva),
            };
            section.bytes.to_mut()[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
            if relocation.kind == BlobRelocationKind::Absolute {
                abs64.push(at);
            }
            patched = true;
            break;
        }
        if !patched {
            return Err(format!("blob 重定位 {} 越过已布局节", relocation.blob));
        }
    }
    Ok(abs64)
}

#[expect(
    clippy::too_many_arguments,
    reason = "零拷贝 blob 重定位需要世界描述符、类型段偏移与节表"
)]
fn apply_world_blob_relocations(
    world: &X64World,
    type_section_rva: u64,
    type_records_off: Option<u64>,
    type_names_off: Option<u64>,
    export_unwind_entries: &[(String, u64)],
    readonly_names: &[String],
    sections: &mut [Section<'_>],
    defined: &SymbolMap<'_>,
) -> Result<Vec<u64>, String> {
    if world.blob_relocations.is_empty() {
        return Ok(Vec::new());
    }
    let text_rva = rva_of(sections, ".text")?;
    let mailbox = mangle::runtime_cached("morestack_mailbox");
    let mut data_symbols: HashSet<&str> = HashSet::with_capacity_and_hasher(
        world.constants.len()
            + export_unwind_entries.len()
            + world.globals.len()
            + readonly_names.len()
            + 8,
        Default::default(),
    );
    data_symbols.extend(world.constants.iter().map(|(name, _)| name.as_str()));
    data_symbols.extend(export_unwind_entries.iter().map(|(name, _)| name.as_str()));
    data_symbols.extend(world.globals.iter().map(|(name, _)| name.as_str()));
    data_symbols.extend(readonly_names.iter().map(String::as_str));
    data_symbols.extend([
        "__gugu_cage_control",
        "__gugu_initial_slot",
        "__gugu_runtime_state",
        "__gugu_rt0_payload",
        "__gugu_callback_control",
        mailbox,
    ]);
    let type_records_sym = mangle::type_records_symbol();
    let type_names_sym = mangle::type_names_symbol();
    let mut abs64 = Vec::new();
    for relocation in &world.blob_relocations {
        if !relocation.offset.is_multiple_of(8) {
            return Err("blob 重定位偏移未对齐到 8 字节".to_owned());
        }
        let sym = relocation.symbol.as_str();
        let target_rva = if let Some(off) = type_records_off.filter(|_| sym == type_records_sym) {
            type_section_rva + off
        } else if let Some(off) = type_names_off.filter(|_| sym == type_names_sym) {
            type_section_rva + off
        } else if let Ok(idx) = world
            .type_descriptors
            .binary_search_by(|(name, _)| name.as_str().cmp(sym))
        {
            type_section_rva + world.type_descriptors[idx].1
        } else {
            let target = *defined
                .get(sym)
                .ok_or_else(|| format!("blob 重定位符号 {sym} 没有地址"))?;
            if data_symbols.contains(sym) {
                target
            } else {
                text_rva + target
            }
        };
        let base = *defined
            .get(relocation.blob.as_str())
            .ok_or_else(|| format!("blob 重定位缺少 {} 地址", relocation.blob))?;
        let at = base
            .checked_add(relocation.offset)
            .ok_or_else(|| "blob 重定位地址溢出".to_owned())?;
        let mut patched = false;
        for section in sections.iter_mut() {
            if at < section.rva || at + 8 > section.rva + section.bytes.len() as u64 {
                continue;
            }
            let offset = usize::try_from(at - section.rva).map_err(|_| "blob 偏移超出宿主")?;
            let value = match relocation.kind {
                BlobRelocationKind::Rva => target_rva,
                BlobRelocationKind::Absolute => IMAGE_BASE.wrapping_add(target_rva),
            };
            section.bytes.to_mut()[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
            if relocation.kind == BlobRelocationKind::Absolute {
                abs64.push(at);
            }
            patched = true;
            break;
        }
        if !patched {
            return Err(format!("blob 重定位 {} 越过已布局节", relocation.blob));
        }
    }
    Ok(abs64)
}

/// `.data` 内容：IAT 之后是按 64/8 对齐的保留可写区（初始槽、runtime 状态区、启动载荷、静态块），
/// 全部零初始化。
fn data_with_reserved<'a>(
    iat: Vec<u8>,
    globals: &'a std::collections::BTreeMap<String, u64>,
) -> Result<(Vec<u8>, ReservedData<'a>), String> {
    data_with_reserved_iter(
        iat,
        globals.len(),
        globals.iter().map(|(k, v)| (k.as_str(), *v)),
    )
}

fn data_with_reserved_iter<'a, I>(
    iat: Vec<u8>,
    global_count: usize,
    globals: I,
) -> Result<(Vec<u8>, ReservedData<'a>), String>
where
    I: IntoIterator<Item = (&'a str, u64)>,
{
    let slot = align_up(iat.len() as u64, 64)?;
    let state = align_up(slot + entry::INITIAL_SLOT_BYTES, 64)?;
    let payload = align_up(state + entry::RUNTIME_STATE_BYTES, 8)?;
    let cage = align_up(payload + entry::Rt0Payload::bytes(), 16)?;
    let mut end = cage + u64::from(crate::runtime::cage_control::CageControlRecord::byte_len());
    let mut blocks = Vec::with_capacity(global_count + 1);
    for (name, bytes) in globals {
        end = align_up(end, 16)?;
        blocks.push((Cow::Borrowed(name), end));
        end = end
            .checked_add(bytes)
            .ok_or_else(|| "静态块偏移溢出".to_owned())?;
    }
    // Windows 信号回调邮箱：SetConsoleCtrlHandler 回调无上下文，经该单元找到 ctl 页。
    end = align_up(end, 16)?;
    blocks.push((Cow::Borrowed("__gugu_signal_mailbox"), end));
    end += 16;
    let mut data = iat;
    data.resize(
        usize::try_from(end).map_err(|_| "保留区超出镜像".to_owned())?,
        0,
    );
    Ok((
        data,
        ReservedData {
            cage,
            slot,
            state,
            payload,
            blocks,
        },
    ))
}

/// 写 rt0 参数块与启动载荷。
///
/// PE 不自举重定位表、也没有 mprotect 收尾，对应的 word 保持 0；参数块与保留区里的地址都是
/// RVA，入口 stub 把加载基址写进载荷的 bias 字段后，runtime 用它折算运行时地址。
fn fill_entry(
    sections: &mut [Section<'_>],
    request: &PeRequest,
    defined: &SymbolMap<'_>,
    rdata_at: &SymbolMap<'_>,
    rdata_rva: u64,
    data_rva: u64,
) -> Result<(), String> {
    let rt0_start = mangle::runtime_cached("rt0_start");
    fill_entry_from(
        sections,
        request.entry.as_str(),
        request.bound_glues.contains(rt0_start),
        defined,
        rdata_at,
        rdata_rva,
        data_rva,
    )
}

fn fill_entry_from(
    sections: &mut [Section<'_>],
    entry_symbol: &str,
    rt0_start_bound: bool,
    defined: &SymbolMap<'_>,
    rdata_at: &SymbolMap<'_>,
    rdata_rva: u64,
    data_rva: u64,
) -> Result<(), String> {
    use crate::runtime::entry::Rt0Payload;
    use crate::runtime::entry::rt0_params;
    let rdata = |name: &str| -> Result<u64, String> {
        rdata_at
            .get(name)
            .map(|offset| rdata_rva + offset)
            .ok_or_else(|| format!("缺少 .rdata 符号 {name}"))
    };
    let text_rva = rva_of(sections, ".text")?;
    let rt0_start = mangle::runtime_cached("rt0_start");
    let mut words = [0_u64; rt0_params::WORDS];
    words[rt0_params::ENTRY] = text_rva + defined[entry_symbol];
    words[rt0_params::BOOT_R14] = defined["__gugu_initial_slot"];
    words[rt0_params::PROCESSOR] = rdata("__gugu_processor")?;
    words[rt0_params::RT0_START] = defined
        .get(rt0_start)
        .copied()
        .filter(|_| rt0_start_bound)
        .map_or(0, |offset| text_rva + offset);
    words[rt0_params::PAYLOAD_VA] = defined["__gugu_rt0_payload"];
    words[rt0_params::PAYLOAD_LEN] = Rt0Payload::bytes();
    words[rt0_params::INITIAL_SLOT] = defined["__gugu_initial_slot"];
    words[rt0_params::RUNTIME_STATE] = defined["__gugu_runtime_state"];
    words[rt0_params::COROUTINE_ENTER] = defined
        .get(mangle::runtime_cached("coroutine_enter"))
        .map_or(0, |offset| text_rva + offset);
    // `defined` 里 `.text` 符号是节内偏移，`.data` 保留区是 RVA。
    let params =
        usize::try_from(defined["__gugu_rt0_params"]).map_err(|_| "参数块超出 .text".to_owned())?;
    let payload = usize::try_from(defined["__gugu_rt0_payload"] - data_rva)
        .map_err(|_| "载荷超出 .data".to_owned())?;
    let text = section_bytes(sections, ".text")?;
    for (index, word) in words.iter().enumerate() {
        put_u64_at(text, params + index * 8, *word)?;
    }
    let stackmap_rva = rva_of(sections, ".gugustk")?;
    let stackmap_len = u64::try_from(
        sections
            .iter()
            .find(|section| section.name == ".gugustk")
            .ok_or_else(|| "节 .gugustk 缺失".to_owned())?
            .bytes
            .len(),
    )
    .map_err(|_| "栈图长度溢出".to_owned())?;
    let (unwind_rva, unwind_len) = sections
        .iter()
        .find(|section| section.name == ".xdata")
        .map(|section| {
            (
                section.rva,
                u64::try_from(section.bytes.len()).expect("展开长度"),
            )
        })
        .unwrap_or((0, 0));
    // 载荷字段全部按 Rust 布局派生，PE 侧不再维护独立偏移常数。类型段与 metadata 段在只含
    // 代码的镜像里可能不存在，此时地址与长度按 0 发布。
    let types_rva = sections
        .iter()
        .find(|section| section.name == ".gugutyp")
        .map_or(0, |section| section.rva);
    let types_len = sections
        .iter()
        .find(|section| section.name == ".gugutyp")
        .map_or(Ok(0), |section| {
            u64::try_from(section.bytes.len()).map_err(|_| "类型段长度溢出".to_owned())
        })?;
    let meta_rva = sections
        .iter()
        .find(|section| section.name == ".ggmeta")
        .map_or(0, |section| section.rva);
    let meta_len = sections
        .iter()
        .find(|section| section.name == ".ggmeta")
        .map_or(Ok(0), |section| {
            u64::try_from(section.bytes.len()).map_err(|_| "GC metadata 段长度溢出".to_owned())
        })?;
    let data = section_bytes(sections, ".data")?;
    let fields = [
        (offset_of!(Rt0Payload, revision), Rt0Payload::REVISION),
        (offset_of!(Rt0Payload, main_entry), words[rt0_params::ENTRY]),
        (
            offset_of!(Rt0Payload, initial_slot),
            words[rt0_params::INITIAL_SLOT],
        ),
        (
            offset_of!(Rt0Payload, runtime_state),
            words[rt0_params::RUNTIME_STATE],
        ),
        (
            offset_of!(Rt0Payload, main_return),
            defined
                .get(mangle::runtime_cached("main_return"))
                .map_or(words[rt0_params::ENTRY], |offset| text_rva + offset),
        ),
        (offset_of!(Rt0Payload, stackmap), stackmap_rva),
        (
            offset_of!(Rt0Payload, fragment_base),
            defined["__gugu_fragments_base"],
        ),
        (offset_of!(Rt0Payload, stackmap_len), stackmap_len),
        (offset_of!(Rt0Payload, unwind), unwind_rva),
        (offset_of!(Rt0Payload, unwind_len), unwind_len),
        (offset_of!(Rt0Payload, gc_types), types_rva),
        (offset_of!(Rt0Payload, gc_types_len), types_len),
        (offset_of!(Rt0Payload, gc_meta), meta_rva),
        (offset_of!(Rt0Payload, gc_meta_len), meta_len),
        // `boot_environment` 由 rt0 运行期写入，镜像内保持 0。
    ];
    for (offset, value) in fields {
        put_u64_at(data, payload + offset, value)?;
    }
    Ok(())
}

fn assign_rvas(sections: &mut [Section<'_>]) -> Result<(), String> {
    let header = header_size(sections.len())?;
    let mut rva = align_up(header, SECTION_ALIGN)?;
    let mut raw = header;
    for section in sections.iter_mut() {
        section.rva = rva;
        section.raw = raw;
        let span = section.bytes.len() as u64;
        rva = align_up(rva + span, SECTION_ALIGN)?;
        raw = align_up(raw + span, FILE_ALIGN)?;
    }
    Ok(())
}

fn header_size(section_count: usize) -> Result<u64, String> {
    let bytes = 64 + 4 + 20 + 240 + section_count * 40;
    align_up(bytes as u64, FILE_ALIGN)
}

fn rva_of(sections: &[Section<'_>], name: &str) -> Result<u64, String> {
    sections
        .iter()
        .find(|section| section.name == name)
        .map(|section| section.rva)
        .ok_or_else(|| format!("节 {name} 缺失"))
}

#[expect(
    clippy::too_many_arguments,
    reason = "RIP 修补需要各节 RVA、符号表与导入表"
)]
fn patch_rip(
    sections: &mut [Section<'_>],
    text_rva: u64,
    rdata_rva: u64,
    data_rva: u64,
    defined: &SymbolMap<'_>,
    rdata_at: &SymbolMap<'_>,
    sites: &[RipSite],
    iat_map: &HashMap<&str, u64>,
) -> Result<(), String> {
    let text = section_bytes(sections, ".text")?;
    for site in sites {
        let target = if let Some(offset) = rdata_at.get(site.target.as_str()) {
            rdata_rva + offset
        } else if let Some(offset) = iat_offset(site.target.as_str(), iat_map) {
            data_rva + offset
        } else if let Some(offset) = defined.get(site.target.as_str()) {
            match site.target.as_str() {
                "__gugu_initial_slot" | "__gugu_image_base" => *offset,
                _ => text_rva + offset,
            }
        } else {
            return Err(format!("RIP 目标 {} 不存在", site.target));
        };
        let next = text_rva + site.at as u64 + 4;
        let disp = i64::try_from(target).unwrap_or(0) - i64::try_from(next).unwrap_or(0);
        let disp = i32::try_from(disp).map_err(|_| format!("RIP 位移 {disp} 超出 i32"))?;
        text[site.at..site.at + 4].copy_from_slice(&disp.to_le_bytes());
    }
    Ok(())
}

fn section_bytes<'a>(
    sections: &'a mut [Section<'_>],
    name: &str,
) -> Result<&'a mut Vec<u8>, String> {
    sections
        .iter_mut()
        .find(|section| section.name == name)
        .map(|section| section.bytes.to_mut())
        .ok_or_else(|| format!("节 {name} 缺失"))
}

fn iat_offset(name: &str, iat_map: &HashMap<&str, u64>) -> Option<u64> {
    let symbol = name.strip_prefix("__gugu_iat_")?;
    iat_map.get(symbol).copied()
}

fn fill_imports(
    sections: &mut [Section<'_>],
    rdata_rva: u64,
    data_rva: u64,
    import_at: usize,
    imports: &Imports<'_>,
) -> Result<(), String> {
    let (region, iat) = import_bytes(rdata_rva, data_rva, import_at, imports)?;
    {
        let rdata = section_bytes(sections, ".rdata")?;
        let end = import_at
            .checked_add(region.len())
            .ok_or_else(|| "导入表越界".to_owned())?;
        if end > rdata.len() {
            return Err("导入表越界".to_owned());
        }
        rdata[import_at..end].copy_from_slice(&region);
    }
    let data = section_bytes(sections, ".data")?;
    if data.len() < iat.len() {
        return Err("IAT 长度不一致".to_owned());
    }
    data[..iat.len()].copy_from_slice(&iat);
    Ok(())
}

fn import_bytes(
    rdata_rva: u64,
    data_rva: u64,
    import_at: usize,
    imports: &Imports<'_>,
) -> Result<(Vec<u8>, Vec<u8>), String> {
    let desc = (imports.len() + 1) * 20;
    let ilt: usize = imports
        .iter()
        .map(|(_, symbols)| (symbols.len() + 1) * 8)
        .sum();
    let hint = import_hint_bytes(imports);
    let mut region = vec![0_u8; desc + ilt + hint];
    let mut iat = vec![0_u8; ilt];
    let mut hint_at = desc + ilt;
    let mut ilt_at = desc;
    let mut iat_at = 0_usize;
    for (index, (dll, symbols)) in imports.iter().enumerate() {
        let name_at = hint_at;
        region[hint_at..hint_at + dll.len()].copy_from_slice(dll.as_bytes());
        hint_at += dll.len() + 1;
        let desc_at = index * 20;
        put_u32(
            &mut region,
            desc_at,
            u32::try_from(rdata_rva + import_at as u64 + ilt_at as u64).unwrap_or(0),
        );
        put_u32(
            &mut region,
            desc_at + 12,
            u32::try_from(rdata_rva + import_at as u64 + name_at as u64).unwrap_or(0),
        );
        put_u32(
            &mut region,
            desc_at + 16,
            u32::try_from(data_rva + iat_at as u64).unwrap_or(0),
        );
        for symbol in symbols {
            hint_at = hint_at.next_multiple_of(2);
            let entry_at = hint_at;
            hint_at += 2;
            region[hint_at..hint_at + symbol.len()].copy_from_slice(symbol.as_bytes());
            hint_at += symbol.len() + 1;
            let entry = rdata_rva + import_at as u64 + entry_at as u64;
            put_u64(&mut region, ilt_at, entry);
            put_u64(&mut iat, iat_at, entry);
            ilt_at += 8;
            iat_at += 8;
        }
        ilt_at += 8;
        iat_at += 8;
    }
    Ok((region, iat))
}

struct WorldPeResolveCtx<'a> {
    world: &'a X64World,
    text_rva: u64,
    data_rva: u64,
    type_section_rva: u64,
    type_records_rva: Option<u64>,
    type_names_rva: Option<u64>,
    cold_trap_rva: u64,
    cage_control_rva: u64,
    stub_abort_rva: u64,
    mailbox: &'static str,
    defined: &'a SymbolMap<'a>,
    defined_instances: &'a HashMap32<u64>,
    type_descriptor_rvas: Option<&'a HashMap32<u64>>,
    global_rva_map: Option<&'a HashMap32<u64>>,
    const_rvas: &'a [u64],
    global_rvas: &'a [u64],
    data_symbols: &'a FastSymSet<&'a str>,
    iat_map: &'a HashMap<&'a str, u64>,
}

#[inline]
fn resolve_world_pe_named(name: &str, ctx: &WorldPeResolveCtx<'_>) -> Result<u64, String> {
    if let Some(&val) = ctx.defined.get(name) {
        if name == ctx.mailbox
            || matches!(
                name,
                "__gugu_cage_control"
                    | "__gugu_initial_slot"
                    | "__gugu_runtime_state"
                    | "__gugu_rt0_payload"
                    | "__gugu_callback_control"
            )
            || (!ctx.data_symbols.is_empty() && ctx.data_symbols.contains(name))
        {
            return Ok(val);
        }
        return Ok(ctx.text_rva + val);
    }
    if ctx.world.glues().is_bound_symbol(name) {
        return Err(format!("runtime glue {name} 绑定在镜像内没有定义"));
    }
    Ok(ctx.stub_abort_rva)
}

#[inline]
fn resolve_world_pe_target<'a>(
    target: &'a RelocTarget,
    data_rewrite: &[u32],
    ctx: &WorldPeResolveCtx<'_>,
    scratch: &mut String,
    last_ext: &mut Option<(&'a str, u64)>,
) -> Result<u64, String> {
    use crate::lir::body::Symbol;
    match target {
        RelocTarget::Cold(_) => Ok(ctx.cold_trap_rva),
        RelocTarget::CageControl => Ok(ctx.cage_control_rva),
        RelocTarget::Lir(symbol) => match symbol {
            Symbol::Instance(key) => {
                if let Some(&off) = ctx.defined_instances.get(key) {
                    return Ok(ctx.text_rva + off);
                }
                resolve_world_pe_named(mangle::mangle_symbol_into(symbol, scratch), ctx)
            }
            Symbol::FunctionAdapter {
                target,
                has_environment,
            } => {
                let key = crate::lir::function_adapter::key(target, *has_environment);
                if let Some(&off) = ctx.defined_instances.get(&key) {
                    return Ok(ctx.text_rva + off);
                }
                resolve_world_pe_named(mangle::mangle_symbol_into(symbol, scratch), ctx)
            }
            Symbol::Data(local) => {
                let global = super::codegen::remap_data(data_rewrite, *local);
                if let Some(&pos) = ctx.world.const_blob_index.get(global as usize) {
                    return Ok(ctx.const_rvas[pos as usize]);
                }
                let name = mangle::const_symbol(global);
                resolve_world_pe_named(&name, ctx)
            }
            Symbol::TypeDescriptor(key) => {
                if let Some(map) = ctx.type_descriptor_rvas {
                    if let Some(&rva) = map.get(key) {
                        return Ok(rva);
                    }
                } else if let Some(offset) = ctx.world.type_descriptor_offset(key) {
                    return Ok(ctx.type_section_rva + offset);
                }
                resolve_world_pe_named(mangle::mangle_symbol_into(symbol, scratch), ctx)
            }
            Symbol::TypeRecords => match ctx.type_records_rva {
                Some(rva) => Ok(rva),
                None => resolve_world_pe_named(mangle::type_records_symbol(), ctx),
            },
            Symbol::TypeNames => match ctx.type_names_rva {
                Some(rva) => Ok(rva),
                None => resolve_world_pe_named(mangle::type_names_symbol(), ctx),
            },
            Symbol::External { name, .. } => {
                let name = name.as_str();
                if let Some((prev, rva)) = *last_ext
                    && prev == name
                {
                    return Ok(rva);
                }
                let rva = if name.starts_with("__gugu_iat_") {
                    let offset = iat_offset(name, ctx.iat_map)
                        .ok_or_else(|| format!("Windows 导入槽 {name} 未登记进 IAT"))?;
                    ctx.data_rva + offset
                } else {
                    resolve_world_pe_named(name, ctx)?
                };
                *last_ext = Some((name, rva));
                Ok(rva)
            }
            Symbol::Global { key, .. } => {
                if let Some(map) = ctx.global_rva_map {
                    if let Some(&rva) = map.get(key) {
                        return Ok(rva);
                    }
                } else if let Some(pos) = ctx.world.global_index(key) {
                    return Ok(ctx.global_rvas[pos]);
                }
                resolve_world_pe_named(mangle::mangle_symbol_into(symbol, scratch), ctx)
            }
            Symbol::Vtable {
                interface,
                concrete,
            } => {
                if let Some(pos) = ctx.world.vtable_const_index(interface, concrete) {
                    return Ok(ctx.const_rvas[pos]);
                }
                resolve_world_pe_named(mangle::mangle_symbol_into(symbol, scratch), ctx)
            }
        },
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "零拷贝 PE 代码段修补需要符号偏移表、节表与快速索引表"
)]
fn patch_world_fragments(
    world: &X64World,
    frag_offs: &[u64],
    export_sym_names: &[String],
    export_offs: &[u64],
    active_registered: &[(Cow<'static, str>, &fragments::FragmentBlob)],
    reg_offs: &[u64],
    sections: &mut [Section<'_>],
    text_rva: u64,
    data_rva: u64,
    type_section_rva: u64,
    type_records_off: Option<u64>,
    type_names_off: Option<u64>,
    cage_control_rva: u64,
    defined: &SymbolMap<'_>,
    defined_instances: &HashMap32<u64>,
    const_rvas: &[u64],
    global_rvas: &[u64],
    export_unwind_entries: &[(String, u64)],
    iat_map: &HashMap<&str, u64>,
) -> Result<Vec<u64>, String> {
    let text = section_bytes(sections, ".text")?;
    let mailbox = mangle::runtime_cached("morestack_mailbox");
    let data_symbols: FastSymSet<&str> = world
        .constants
        .iter()
        .map(|(name, _)| name.as_str())
        .chain(export_unwind_entries.iter().map(|(name, _)| name.as_str()))
        .chain(world.globals.iter().map(|(name, _)| name.as_str()))
        .collect();
    let type_descriptor_rvas: Option<HashMap32<u64>> = if world.type_descriptor_keys.len() > 8 {
        let mut map = HashMap32::with_capacity_and_hasher(
            world.type_descriptor_keys.len(),
            Default::default(),
        );
        for (&key, &(_, off)) in world
            .type_descriptor_keys
            .iter()
            .zip(&world.type_descriptors)
        {
            map.insert(key, type_section_rva + off);
        }
        Some(map)
    } else {
        None
    };
    let global_rva_map: Option<HashMap32<u64>> = if world.global_keys.len() > 8 {
        let mut map =
            HashMap32::with_capacity_and_hasher(world.global_keys.len(), Default::default());
        for (&key, &rva) in world.global_keys.iter().zip(global_rvas) {
            map.insert(key, rva);
        }
        Some(map)
    } else {
        None
    };
    let ctx = WorldPeResolveCtx {
        world,
        text_rva,
        data_rva,
        type_section_rva,
        type_records_rva: type_records_off.map(|off| type_section_rva + off),
        type_names_rva: type_names_off.map(|off| type_section_rva + off),
        cold_trap_rva: text_rva + defined["__gugu_cold_trap"],
        cage_control_rva,
        stub_abort_rva: text_rva + defined["__gugu_stub_abort"],
        mailbox,
        defined,
        defined_instances,
        type_descriptor_rvas: type_descriptor_rvas.as_ref(),
        global_rva_map: global_rva_map.as_ref(),
        const_rvas,
        global_rvas,
        data_symbols: &data_symbols,
        iat_map,
    };

    let mut abs64 = Vec::new();
    let mut scratch = String::with_capacity(96);
    for (frag_idx, fragment) in world.fragments.iter().enumerate() {
        patch_world_code_item(
            text,
            frag_offs[frag_idx],
            fragment.symbol.as_str(),
            &fragment.bytes,
            &fragment.relocations,
            false,
            world.data_rewrite(frag_idx),
            &ctx,
            &mut scratch,
            &mut abs64,
        )?;
    }
    for (exp_idx, export) in world.native_exports.iter().enumerate() {
        patch_world_code_item(
            text,
            export_offs[exp_idx],
            export_sym_names[exp_idx].as_str(),
            &export.bytes,
            &export.relocations,
            true,
            &[],
            &ctx,
            &mut scratch,
            &mut abs64,
        )?;
    }
    for (reg_idx, (name, blob)) in active_registered.iter().enumerate() {
        patch_world_code_item(
            text,
            reg_offs[reg_idx],
            name.as_ref(),
            &blob.bytes,
            &blob.relocations,
            true,
            &[],
            &ctx,
            &mut scratch,
            &mut abs64,
        )?;
    }
    Ok(abs64)
}

#[expect(
    clippy::too_many_arguments,
    reason = "单遍拷贝与修补单个 PE 代码片段需要片段元信息、解析上下文与复写缓冲"
)]
fn patch_world_code_item(
    text: &mut [u8],
    base: u64,
    name: &str,
    bytes: &[u8],
    relocations: &[super::inst::Relocation],
    force_pc_rel32: bool,
    data_rewrite: &[u32],
    ctx: &WorldPeResolveCtx<'_>,
    scratch: &mut String,
    abs64: &mut Vec<u64>,
) -> Result<(), String> {
    let start = usize::try_from(base).map_err(|_| "符号偏移越界".to_owned())?;
    let end = start
        .checked_add(bytes.len())
        .ok_or_else(|| format!("符号 {name} 超出镜像"))?;
    if end > text.len() {
        return Err(format!("符号 {name} 超出镜像"));
    }
    text[start..end].copy_from_slice(bytes);
    let mut prev_offset: Option<u32> = None;
    let mut extra_seen: Option<HashSet<u32>> = None;
    let mut last_ext: Option<(&str, u64)> = None;
    for (idx, reloc) in relocations.iter().enumerate() {
        let offset = reloc.offset;
        if let Some(ref mut seen) = extra_seen {
            if !seen.insert(offset) {
                let slot = base + u64::from(offset);
                return Err(format!("重定位槽 {slot:#x} 重复"));
            }
        } else if let Some(prev) = prev_offset {
            if offset == prev {
                let slot = base + u64::from(offset);
                return Err(format!("重定位槽 {slot:#x} 重复"));
            }
            if offset < prev {
                let mut seen =
                    HashSet::with_capacity_and_hasher(relocations.len(), Default::default());
                for earlier in &relocations[..idx] {
                    seen.insert(earlier.offset);
                }
                if !seen.insert(offset) {
                    let slot = base + u64::from(offset);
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
        if offset as usize + width > bytes.len() {
            return Err(format!("重定位超出符号 {name}"));
        }
        let slot = base + u64::from(offset);
        let target_rva =
            resolve_world_pe_target(&reloc.target, data_rewrite, ctx, scratch, &mut last_ext)?;
        let at = usize::try_from(slot).map_err(|_| "重定位槽越界".to_owned())?;
        match kind {
            RelocKind::PcRel32 => {
                let disp = pc_rel32(ctx.text_rva + slot, target_rva, reloc.addend)?;
                text[at..at + 4].copy_from_slice(&disp.to_le_bytes());
            }
            RelocKind::Abs64 => {
                let value = IMAGE_BASE
                    .wrapping_add(target_rva)
                    .wrapping_add(reloc.addend as u64);
                text[at..at + 8].copy_from_slice(&value.to_le_bytes());
                abs64.push(ctx.text_rva + slot);
            }
            RelocKind::Rva32 => {
                let value = u32::try_from(target_rva.wrapping_add(reloc.addend as u64))
                    .map_err(|_| "RVA 超出 u32".to_owned())?;
                text[at..at + 4].copy_from_slice(&value.to_le_bytes());
            }
        }
    }
    Ok(())
}

fn patch_fragments(
    request: &PeRequest,
    sections: &mut [Section<'_>],
    text_rva: u64,
    data_rva: u64,
    defined: &SymbolMap<'_>,
    iat_map: &HashMap<&str, u64>,
) -> Result<Vec<u64>, String> {
    let total_relocs: usize = request.symbols.iter().map(|s| s.relocs.len()).sum();
    let mut seen: HashSet<u64> =
        HashSet::with_capacity_and_hasher(total_relocs, Default::default());
    let mut abs64 = Vec::new();
    // 类型描述符落在真实 `.gugutyp` 记录上：地址是 section RVA 加记录偏移，属于数据而非文本。
    let type_section_rva = if request.type_descriptors.is_empty() {
        0
    } else {
        rva_of(sections, TYPE_SECTION_NAME)?
    };
    let text = section_bytes(sections, ".text")?;
    let mailbox = mangle::runtime_cached("morestack_mailbox");
    let data_symbols: HashSet<&str> = request
        .constants
        .iter()
        .map(|(name, _)| name.as_str())
        .chain(request.globals.keys().map(String::as_str))
        .chain([
            "__gugu_cage_control",
            "__gugu_initial_slot",
            "__gugu_runtime_state",
            "__gugu_rt0_payload",
            "__gugu_callback_control",
            mailbox,
        ])
        .collect();
    for symbol in &request.symbols {
        let base = *defined
            .get(symbol.name.as_str())
            .ok_or_else(|| format!("符号 {} 没有地址", symbol.name))?;
        let start = usize::try_from(base).map_err(|_| "符号偏移越界".to_owned())?;
        let end = start
            .checked_add(symbol.bytes.len())
            .ok_or_else(|| format!("符号 {} 超出镜像", symbol.name))?;
        if end > text.len() {
            return Err(format!("符号 {} 超出镜像", symbol.name));
        }
        text[start..end].copy_from_slice(&symbol.bytes);
        for reloc in &symbol.relocs {
            let width = match reloc.kind {
                RelocKindCode::PcRel32 | RelocKindCode::Rva32 => 4,
                RelocKindCode::Abs64 => 8,
                RelocKindCode::Unknown(kind) => return Err(format!("未知重定位 {kind}")),
            };
            if reloc.offset as usize + width > symbol.bytes.len() {
                return Err(format!("重定位超出符号 {}", symbol.name));
            }
            let slot = base + u64::from(reloc.offset);
            if !seen.insert(slot) {
                return Err(format!("重定位槽 {slot:#x} 重复"));
            }
            let target_rva = if reloc.target.starts_with("__gugu_iat_") {
                let offset = iat_offset(&reloc.target, iat_map)
                    .ok_or_else(|| format!("Windows 导入槽 {} 未登记进 IAT", reloc.target))?;
                data_rva + offset
            } else if let Some(offset) = request.type_descriptors.get(reloc.target.as_str()) {
                type_section_rva + offset
            } else {
                let target = resolve_target(&reloc.target, defined, &request.bound_glues)?;
                if data_symbols.contains(reloc.target.as_str()) {
                    target
                } else {
                    text_rva + target
                }
            };
            let at = usize::try_from(slot).map_err(|_| "重定位槽越界".to_owned())?;
            match reloc.kind {
                RelocKindCode::PcRel32 => {
                    let disp = pc_rel32(text_rva + slot, target_rva, reloc.addend)?;
                    text[at..at + 4].copy_from_slice(&disp.to_le_bytes());
                }
                RelocKindCode::Abs64 => {
                    let value = IMAGE_BASE
                        .wrapping_add(target_rva)
                        .wrapping_add(reloc.addend as u64);
                    text[at..at + 8].copy_from_slice(&value.to_le_bytes());
                    abs64.push(text_rva + slot);
                }
                RelocKindCode::Rva32 => {
                    let value = u32::try_from(target_rva.wrapping_add(reloc.addend as u64))
                        .map_err(|_| "RVA 超出 u32".to_owned())?;
                    text[at..at + 4].copy_from_slice(&value.to_le_bytes());
                }
                RelocKindCode::Unknown(kind) => return Err(format!("未知重定位 {kind}")),
            }
        }
    }
    Ok(abs64)
}

fn resolve_target(
    name: &str,
    defined: &SymbolMap<'_>,
    bound: &std::collections::BTreeSet<String>,
) -> Result<u64, String> {
    if let Some(offset) = defined.get(name) {
        return Ok(*offset);
    }
    if bound.contains(name) {
        return Err(format!("runtime glue {name} 绑定在镜像内没有定义"));
    }
    Ok(defined["__gugu_stub_abort"])
}

#[inline(always)]
fn pc_rel32(from: u64, to: u64, addend: i64) -> Result<i32, String> {
    #[cold]
    fn overflow_err(msg: &'static str) -> String {
        msg.to_owned()
    }
    #[cold]
    fn range_err(disp: i64) -> String {
        format!("PC 相对位移 {disp} 超出 i32")
    }
    let next = i64::try_from(from)
        .ok()
        .and_then(|value| value.checked_add(4))
        .ok_or_else(|| overflow_err("PC 溢出"))?;
    let target = i64::try_from(to).map_err(|_| overflow_err("目标地址溢出"))?;
    let disp = target
        .checked_sub(next)
        .and_then(|value| value.checked_add(addend))
        .ok_or_else(|| overflow_err("PC 相对位移溢出"))?;
    i32::try_from(disp).map_err(|_| range_err(disp))
}

fn fill_pdata(sections: &mut [Section<'_>], fragment_rva: u64) -> Result<(), String> {
    let Some(xdata_index) = sections.iter().position(|section| section.name == ".xdata") else {
        return Ok(());
    };
    let xdata_rva = sections[xdata_index].rva;
    let blob: &[u8] = &sections[xdata_index].bytes;
    if blob.len() < 48 || &blob[..8] != b"GUGUUN01" {
        return Err("展开节缺少 GUGUUN01".to_owned());
    }
    let platform = u64::from_le_bytes(blob[28..36].try_into().unwrap_or([0; 8])) as usize;
    if platform + 4 > blob.len() {
        return Err("展开平台尾越界".to_owned());
    }
    let count = u32::from_le_bytes(blob[platform..platform + 4].try_into().unwrap_or([0; 4]));
    let pdata_at = platform + 4;
    let info_base = pdata_at + count as usize * 12;
    if info_base > blob.len() {
        return Err("展开平台尾越界".to_owned());
    }
    let mut pdata = Vec::with_capacity(count as usize * 12);
    for index in 0..count as usize {
        let at = pdata_at + index * 12;
        let begin = u32::from_le_bytes(blob[at..at + 4].try_into().unwrap_or([0; 4]));
        let end = u32::from_le_bytes(blob[at + 4..at + 8].try_into().unwrap_or([0; 4]));
        let info = u32::from_le_bytes(blob[at + 8..at + 12].try_into().unwrap_or([0; 4]));
        let image_begin = u32::try_from(fragment_rva + u64::from(begin))
            .map_err(|_| "展开 RVA 超出 u32".to_owned())?;
        let image_end = u32::try_from(fragment_rva + u64::from(end))
            .map_err(|_| "展开 RVA 超出 u32".to_owned())?;
        let info_rva = u32::try_from(xdata_rva + info_base as u64 + u64::from(info))
            .map_err(|_| "UNWIND_INFO RVA 超出 u32".to_owned())?;
        pdata.extend_from_slice(&image_begin.to_le_bytes());
        pdata.extend_from_slice(&image_end.to_le_bytes());
        pdata.extend_from_slice(&info_rva.to_le_bytes());
    }
    let section = section_bytes(sections, ".pdata")?;
    *section = pdata;
    Ok(())
}

fn reloc_bytes(slots: &[u64]) -> Result<Vec<u8>, String> {
    let mut pages: BTreeMap<u64, Vec<u16>> = BTreeMap::new();
    for slot in slots {
        let page = slot & !0xfff;
        let offset = u16::try_from(slot - page).map_err(|_| "重定位页内偏移越界".to_owned())?;
        pages.entry(page).or_default().push(DIR64 | offset);
    }
    let mut bytes = Vec::new();
    for (page, mut entries) in pages {
        if entries.len() % 2 == 1 {
            entries.push(0);
        }
        let size = 8 + entries.len() * 2;
        bytes.extend_from_slice(&u32::try_from(page).unwrap_or(0).to_le_bytes());
        bytes.extend_from_slice(&(size as u32).to_le_bytes());
        for entry in entries {
            bytes.extend_from_slice(&entry.to_le_bytes());
        }
    }
    Ok(bytes)
}

fn write_image(
    request: &PeRequest,
    sections: &[Section<'_>],
    import_at: usize,
    imports: &Imports<'_>,
) -> Result<Vec<u8>, String> {
    write_image_from(request.dll, sections, import_at, imports)
}

fn write_image_from(
    dll: bool,
    sections: &[Section<'_>],
    import_at: usize,
    imports: &Imports<'_>,
) -> Result<Vec<u8>, String> {
    // 空节没有映射范围；尤其尾部空节的 RVA 等于 SizeOfImage，Windows loader 会拒绝。
    let populated = || sections.iter().filter(|section| !section.bytes.is_empty());
    let section_count = populated().count();
    let header = usize::try_from(header_size(section_count)?).map_err(|_| "PE header 越界")?;
    let last = populated().next_back().ok_or_else(|| "没有节".to_owned())?;
    let last_bytes = u64::try_from(last.bytes.len()).map_err(|_| "PE 节大小越界")?;
    let file_len = usize::try_from(align_up(last.raw + last_bytes, FILE_ALIGN)?)
        .map_err(|_| "PE 文件大小越界")?;
    let mut file = vec![0_u8; file_len.max(header)];
    file[0] = b'M';
    file[1] = b'Z';
    file[0x3c..0x40].copy_from_slice(&64_u32.to_le_bytes());
    file[64..68].copy_from_slice(b"PE\0\0");
    put_u16_at(&mut file, 68, 0x8664)?;
    put_u16_at(
        &mut file,
        70,
        u16::try_from(section_count).map_err(|_| "PE 节数量越界")?,
    )?;
    put_u16_at(&mut file, 84, 240)?;
    let characteristics = if dll { 0x2022 } else { 0x0022 };
    put_u16_at(&mut file, 86, characteristics)?;
    put_u16_at(&mut file, 88, 0x20b)?;
    let text = sections
        .iter()
        .find(|section| section.name == ".text")
        .ok_or_else(|| "缺少 .text".to_owned())?;
    put_u32_at(&mut file, 88 + 16, text.rva as u32)?;
    put_u32_at(&mut file, 88 + 20, text.rva as u32)?;
    put_u64_at(&mut file, 88 + 24, IMAGE_BASE)?;
    put_u32_at(&mut file, 88 + 32, SECTION_ALIGN as u32)?;
    put_u32_at(&mut file, 88 + 36, FILE_ALIGN as u32)?;
    put_u16_at(&mut file, 88 + 40, 6)?;
    put_u16_at(&mut file, 88 + 48, 6)?;
    let image_end = align_up(last.rva + last.bytes.len() as u64, SECTION_ALIGN)?;
    put_u32_at(&mut file, 88 + 56, image_end as u32)?;
    put_u32_at(&mut file, 88 + 60, header as u32)?;
    put_u16_at(&mut file, 88 + 68, 3)?;
    put_u16_at(&mut file, 88 + 70, 0x0160)?;
    put_u64_at(&mut file, 88 + 72, 0x10_0000)?;
    put_u64_at(&mut file, 88 + 80, 0x1000)?;
    put_u64_at(&mut file, 88 + 88, 0x10_0000)?;
    put_u64_at(&mut file, 88 + 96, 0x1000)?;
    put_u32_at(&mut file, 88 + 108, 16)?;
    write_directories(&mut file, sections, import_at, imports)?;
    for (index, section) in populated().enumerate() {
        reject_section(section)?;
        let at = 328 + index * 40;
        let mut name = [0_u8; 8];
        let raw = section.name.as_bytes();
        name[..raw.len().min(8)].copy_from_slice(&raw[..raw.len().min(8)]);
        file[at..at + 8].copy_from_slice(&name);
        put_u32_at(&mut file, at + 8, section.bytes.len() as u32)?;
        put_u32_at(&mut file, at + 12, section.rva as u32)?;
        let raw_size = align_up(section.bytes.len() as u64, FILE_ALIGN)? as u32;
        put_u32_at(&mut file, at + 16, raw_size)?;
        put_u32_at(&mut file, at + 20, section.raw as u32)?;
        put_u32_at(&mut file, at + 36, section.characteristics)?;
        let raw_at = section.raw as usize;
        let end = raw_at + section.bytes.len();
        if end > file.len() {
            return Err(format!("节 {} 超出文件", section.name));
        }
        file[raw_at..end].copy_from_slice(&section.bytes);
    }
    Ok(file)
}

fn write_directories(
    file: &mut [u8],
    sections: &[Section<'_>],
    import_at: usize,
    imports: &Imports<'_>,
) -> Result<(), String> {
    let rdata = sections
        .iter()
        .find(|section| section.name == ".rdata")
        .ok_or_else(|| "缺少 .rdata".to_owned())?;
    let data = sections
        .iter()
        .find(|section| section.name == ".data")
        .ok_or_else(|| "缺少 .data".to_owned())?;
    let pdata = sections
        .iter()
        .find(|section| section.name == ".pdata")
        .ok_or_else(|| "缺少 .pdata".to_owned())?;
    let reloc = sections
        .iter()
        .find(|section| section.name == ".reloc")
        .ok_or_else(|| "缺少 .reloc".to_owned())?;
    let dir = 88 + 112;
    let exports = sections
        .iter()
        .find(|section| section.name == ".edata")
        .ok_or("缺少导出节")?;
    put_directory(file, dir, exports.rva, exports.bytes.len() as u64)?;
    put_directory(
        file,
        dir + 8,
        rdata.rva + import_at as u64,
        ((imports.len() + 1) * 20) as u64,
    )?;
    put_directory(file, dir + 24, pdata.rva, pdata.bytes.len() as u64)?;
    put_directory(file, dir + 40, reloc.rva, reloc.bytes.len() as u64)?;
    let iat_bytes: usize = imports
        .iter()
        .map(|(_, symbols)| (symbols.len() + 1) * 8)
        .sum();
    put_directory(file, dir + 96, data.rva, iat_bytes as u64)?;
    Ok(())
}

fn put_directory(file: &mut [u8], at: usize, rva: u64, size: u64) -> Result<(), String> {
    if size == 0 {
        return Ok(());
    }
    put_u32_at(file, at, u32::try_from(rva).unwrap_or(0))?;
    put_u32_at(file, at + 4, u32::try_from(size).unwrap_or(0))?;
    Ok(())
}

fn reject_section(section: &Section<'_>) -> Result<(), String> {
    let execute = section.characteristics & 0x2000_0000 != 0;
    let write = section.characteristics & 0x8000_0000 != 0;
    reject_writable_executable(write, execute)
}

/// 可写且可执行的节是非法权限。
pub fn reject_writable_executable(write: bool, execute: bool) -> Result<(), String> {
    if write && execute {
        return Err("节权限不能同时可写可执行".to_owned());
    }
    Ok(())
}

fn archive_ready() -> Result<(), String> {
    static SELF_CHECK: std::sync::OnceLock<Result<(), String>> = std::sync::OnceLock::new();
    SELF_CHECK
        .get_or_init(|| {
            let packed = pack_coff_archive(&[]);
            extract_coff_archive(&packed, &[]).map(|_| ())
        })
        .clone()
}

/// 写出确定性的 COFF archive：时间戳、uid、gid 为 0。
pub fn pack_coff_archive(members: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = b"!<arch>\n".to_vec();
    for (name, bytes) in members {
        let mut header = [b' '; 60];
        let raw = name.as_bytes();
        header[..raw.len().min(16)].copy_from_slice(&raw[..raw.len().min(16)]);
        header[16..28].copy_from_slice(b"0           ");
        header[28..34].copy_from_slice(b"0     ");
        header[34..40].copy_from_slice(b"0     ");
        header[40..48].copy_from_slice(b"100644  ");
        let size = format!("{:<10}", bytes.len());
        header[48..58].copy_from_slice(size.as_bytes());
        header[58..60].copy_from_slice(b"`\n");
        out.extend_from_slice(&header);
        out.extend_from_slice(bytes);
        if bytes.len() % 2 == 1 {
            out.push(b'\n');
        }
    }
    out
}

/// 按成员名抽取 COFF archive。
pub fn extract_coff_archive(archive: &[u8], needed: &[String]) -> Result<Vec<Vec<u8>>, String> {
    if !archive.starts_with(b"!<arch>\n") {
        return Err("不是 COFF archive".to_owned());
    }
    let mut members = BTreeMap::new();
    let mut cursor = 8_usize;
    while cursor + 60 <= archive.len() {
        let header = &archive[cursor..cursor + 60];
        if &header[58..60] != b"`\n" {
            return Err("archive 头魔数不符".to_owned());
        }
        let name = std::str::from_utf8(&header[..16])
            .map_err(|_| "archive 成员名不是 UTF-8".to_owned())?
            .trim_end_matches([' ', '/'])
            .to_owned();
        let size: usize = std::str::from_utf8(&header[48..58])
            .map_err(|_| "archive 长度不是 UTF-8".to_owned())?
            .trim()
            .parse()
            .map_err(|_| "archive 长度非法".to_owned())?;
        let body = cursor + 60;
        let end = body
            .checked_add(size)
            .ok_or_else(|| "archive 成员越界".to_owned())?;
        if end > archive.len() {
            return Err("archive 成员越界".to_owned());
        }
        members.insert(name, archive[body..end].to_vec());
        cursor = end + (size & 1);
    }
    let mut out = Vec::new();
    for name in needed {
        let bytes = members
            .get(name)
            .ok_or_else(|| format!("归档缺少符号 {name}"))?;
        out.push(bytes.clone());
    }
    Ok(out)
}

fn fingerprint(bytes: &[u8]) -> [u8; 32] {
    *blake3::Hasher::new_derive_key("gugu-pe32-image-v1")
        .update(bytes)
        .finalize()
        .as_bytes()
}

fn align_up(value: u64, align: u64) -> Result<u64, String> {
    if !align.is_power_of_two() {
        return Err("对齐不是 2 的幂".to_owned());
    }
    value
        .checked_add(align - 1)
        .map(|sum| sum & !(align - 1))
        .ok_or_else(|| "对齐溢出".to_owned())
}

fn pad_to(bytes: &mut Vec<u8>, len: usize) {
    if bytes.len() < len {
        bytes.resize(len, 0);
    }
}

fn put_u16_at(file: &mut [u8], at: usize, value: u16) -> Result<(), String> {
    file.get_mut(at..at + 2)
        .ok_or_else(|| "写入越界".to_owned())?
        .copy_from_slice(&value.to_le_bytes());
    Ok(())
}

fn put_u32_at(file: &mut [u8], at: usize, value: u32) -> Result<(), String> {
    file.get_mut(at..at + 4)
        .ok_or_else(|| "写入越界".to_owned())?
        .copy_from_slice(&value.to_le_bytes());
    Ok(())
}

fn put_u64_at(file: &mut [u8], at: usize, value: u64) -> Result<(), String> {
    file.get_mut(at..at + 8)
        .ok_or_else(|| "写入越界".to_owned())?
        .copy_from_slice(&value.to_le_bytes());
    Ok(())
}

fn put_u32(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u64(bytes: &mut [u8], at: usize, value: u64) {
    bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
}
