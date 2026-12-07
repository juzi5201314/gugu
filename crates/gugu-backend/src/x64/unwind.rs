//! 统一 unwind 记录与目标展开表。
//!
//! 每个函数一条 `UnwindFunction`，落地记录按 `pc_start` 不重叠。Linux 尾部是
//! DWARF CFI CIE/FDE（augmentation `zR`，地址按 udata8），FDE 的 LSDA 指向落地
//! 表；Windows 尾部是 `RUNTIME_FUNCTION` 与 `UNWIND_INFO`。两边都从同一组记录生成。

use crate::target::TargetName;

const HEADER_BYTES: usize = 48;

/// 有 frame。
const FLAG_FRAME: u16 = 1;
/// 入口容量检查。
const FLAG_ENTRY: u16 = 1 << 1;
/// 存在落地记录。
const FLAG_LANDING: u16 = 1 << 2;

/// 一个函数的展开记录。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UnwindFunction {
    pub code_rva: u64,
    pub code_size: u32,
    pub frame_size: u32,
    pub saved_gpr_mask: u16,
    pub landing_start: u32,
    pub landing_count: u16,
    pub flags: u16,
}

impl UnwindFunction {
    pub fn new(
        code_rva: u64,
        code_size: u32,
        frame_size: u32,
        saved: &[(u8, u32)],
        landing_start: u32,
        landing_count: u16,
        checked: bool,
    ) -> Self {
        let mut flags = 0;
        if frame_size != 0 {
            flags |= FLAG_FRAME;
        }
        if checked {
            flags |= FLAG_ENTRY;
        }
        if landing_count != 0 {
            flags |= FLAG_LANDING;
        }
        Self {
            code_rva,
            code_size,
            frame_size,
            saved_gpr_mask: saved_mask(saved),
            landing_start,
            landing_count,
            flags,
        }
    }
}

/// 一条落地记录。`cleanup == u32::MAX` 表示只恢复传播。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Landing {
    pub pc_start: u32,
    pub pc_end: u32,
    pub landing_pc: u32,
    pub cleanup: u32,
}

/// 编码统一记录与当前目标的平台展开表。
pub fn encode(
    target: TargetName,
    functions: &[UnwindFunction],
    landings: &[Landing],
    saves: &[Vec<(u8, u32)>],
) -> Result<Vec<u8>, String> {
    let slices: Vec<&[(u8, u32)]> = saves.iter().map(Vec::as_slice).collect();
    encode_slices(target, functions, landings, &slices, false)
}

/// 内部切片入口：避免调用方为 `saves` 逐函数克隆 `Vec<(u8, u32)>` 与重复 `verify_records`。
pub(super) fn encode_slices(
    target: TargetName,
    functions: &[UnwindFunction],
    landings: &[Landing],
    saves: &[&[(u8, u32)]],
    verified: bool,
) -> Result<Vec<u8>, String> {
    if !verified {
        verify_records(functions, landings)?;
    }
    let canonical_len = functions.len() * 32 + landings.len() * 16;
    let platform_estimate = match target {
        TargetName::X86_64Linux | TargetName::X86_64Macos => {
            eh_frame_len(functions.len(), landings.len())
        }
        TargetName::X86_64Windows => 4 + functions.len() * 28 + landings.len() * 16,
        TargetName::Aarch64Linux | TargetName::Aarch64Macos => {
            unreachable!("aarch64 目标不进入 x64 unwind")
        }
    };
    let mut output = Vec::with_capacity(HEADER_BYTES + canonical_len + platform_estimate);
    output.resize(HEADER_BYTES, 0);
    for function in functions {
        let mut rec = [0_u8; 32];
        rec[0..8].copy_from_slice(&function.code_rva.to_le_bytes());
        rec[8..12].copy_from_slice(&function.code_size.to_le_bytes());
        rec[12..16].copy_from_slice(&function.frame_size.to_le_bytes());
        rec[16..18].copy_from_slice(&function.saved_gpr_mask.to_le_bytes());
        rec[18..22].copy_from_slice(&function.landing_start.to_le_bytes());
        rec[22..24].copy_from_slice(&function.landing_count.to_le_bytes());
        rec[24..26].copy_from_slice(&function.flags.to_le_bytes());
        output.extend_from_slice(&rec);
    }
    for landing in landings {
        let mut rec = [0_u8; 16];
        rec[0..4].copy_from_slice(&landing.pc_start.to_le_bytes());
        rec[4..8].copy_from_slice(&landing.pc_end.to_le_bytes());
        rec[8..12].copy_from_slice(&landing.landing_pc.to_le_bytes());
        rec[12..16].copy_from_slice(&landing.cleanup.to_le_bytes());
        output.extend_from_slice(&rec);
    }
    let canonical_offset = HEADER_BYTES as u64;
    let platform_offset = output.len() as u64;
    match target {
        TargetName::X86_64Linux | TargetName::X86_64Macos => {
            write_eh_frame(&mut output, functions, landings);
        }
        TargetName::X86_64Windows => write_windows(&mut output, functions, landings, saves)?,
        TargetName::Aarch64Linux | TargetName::Aarch64Macos => {
            unreachable!("aarch64 目标不进入 x64 unwind")
        }
    }
    let section_len = output.len() as u64;
    output[..8].copy_from_slice(b"GUGUUN01");
    output[8..10].copy_from_slice(&1_u16.to_le_bytes());
    output[10] = u8::from(matches!(target, TargetName::X86_64Windows));
    output[12..16].copy_from_slice(&(functions.len() as u32).to_le_bytes());
    output[16..20].copy_from_slice(&(landings.len() as u32).to_le_bytes());
    output[20..28].copy_from_slice(&canonical_offset.to_le_bytes());
    output[28..36].copy_from_slice(&platform_offset.to_le_bytes());
    output[36..44].copy_from_slice(&section_len.to_le_bytes());
    verify_encoded(&output, functions.len(), landings.len())?;
    Ok(output)
}

/// 展开记录的代码范围不重叠，落地范围在函数内且互不重叠。
pub fn verify_records(functions: &[UnwindFunction], landings: &[Landing]) -> Result<(), String> {
    for pair in functions.windows(2) {
        if pair[0].code_rva >= pair[1].code_rva {
            return Err("展开函数没有按 code_rva 严格递增".to_owned());
        }
        let end = pair[0]
            .code_rva
            .checked_add(u64::from(pair[0].code_size))
            .ok_or_else(|| "展开函数代码范围溢出".to_owned())?;
        if pair[1].code_rva < end {
            return Err("展开函数代码范围重叠".to_owned());
        }
    }
    for function in functions {
        let start = function.landing_start as usize;
        let count = function.landing_count as usize;
        let end = start
            .checked_add(count)
            .ok_or_else(|| "落地范围溢出".to_owned())?;
        if end > landings.len() {
            return Err("落地范围越出展开表".to_owned());
        }
        for pair in landings[start..end].windows(2) {
            if pair[0].pc_start >= pair[1].pc_start || pair[0].pc_end > pair[1].pc_start {
                return Err("落地范围重叠或没有按起点递增".to_owned());
            }
        }
        for landing in &landings[start..end] {
            if landing.pc_start >= landing.pc_end || landing.pc_end > function.code_size {
                return Err("落地范围越出函数代码".to_owned());
            }
            if landing.landing_pc >= function.code_size {
                return Err("落地 PC 越出函数代码".to_owned());
            }
        }
    }
    Ok(())
}

fn verify_encoded(bytes: &[u8], functions: usize, landings: usize) -> Result<(), String> {
    if bytes.len() < HEADER_BYTES || &bytes[..8] != b"GUGUUN01" {
        return Err("展开 section 魔数不匹配".to_owned());
    }
    let function_count = u32::from_le_bytes(bytes[12..16].try_into().expect("计数字段"));
    let landing_count = u32::from_le_bytes(bytes[16..20].try_into().expect("计数字段"));
    if function_count as usize != functions || landing_count as usize != landings {
        return Err("展开 section 计数与记录不一致".to_owned());
    }
    let section_len = u64::from_le_bytes(bytes[36..44].try_into().expect("长度字段"));
    if section_len as usize != bytes.len() {
        return Err("展开 section 长度不一致".to_owned());
    }
    Ok(())
}

fn saved_mask(saves: &[(u8, u32)]) -> u16 {
    let mut mask = 0_u16;
    for (code, _) in saves {
        if let Some(bit) = stackmap_bit(*code) {
            mask |= bit;
        }
    }
    mask
}

/// 机器编码到栈图位号。`rsp` 没有根位。
fn stackmap_bit(code: u8) -> Option<u16> {
    let bit = match code {
        0 => 0,  // rax
        1 => 2,  // rcx
        2 => 3,  // rdx
        3 => 1,  // rbx
        5 => 6,  // rbp
        6 => 4,  // rsi
        7 => 5,  // rdi
        8 => 7,  // r8
        9 => 8,  // r9
        10 => 9, // r10
        11 => 10,
        12 => 11,
        13 => 12,
        14 => 13,
        15 => 14,
        _ => return None,
    };
    Some(1 << bit)
}

/// CIE 固定字节（长度 13 + 4 字节长度头 = 17 字节）。
const EH_FRAME_CIE: [u8; 17] = [
    13, 0, 0, 0, // length = 13
    0, 0, 0, 0, // CIE id = 0
    1, // version = 1
    b'z', b'R', 0,    // augmentation "zR\0"
    1,    // code alignment factor
    0x78, // data alignment factor (-8)
    16,   // return address register
    1,    // augmentation data length
    0x04, // FDE encoding (udata8)
];

/// 单条 FDE 固定总长度：4(len) + 4(ptr) + 8(rva) + 8(size) + 1(aug_len) + 8(lsda_at) = 33 字节。
const EH_FRAME_FDE_LEN: usize = 33;

fn eh_frame_len(functions: usize, landings: usize) -> usize {
    EH_FRAME_CIE.len() + functions * (EH_FRAME_FDE_LEN + 4) + landings * 16
}

fn write_eh_frame(output: &mut Vec<u8>, functions: &[UnwindFunction], landings: &[Landing]) {
    let base = output.len();
    output.extend_from_slice(&EH_FRAME_CIE);
    let mut lsda_cursor = 0_u64;
    let fde_body_len = ((EH_FRAME_FDE_LEN - 4) as u32).to_le_bytes();
    for function in functions {
        let count = function.landing_count as usize;
        let lsda_at = lsda_cursor;
        lsda_cursor += 4 + (count as u64) * 16;
        let pointer = u32::try_from(output.len() + 4 - base).expect("FDE 偏移");
        let mut fde = [0_u8; EH_FRAME_FDE_LEN];
        fde[0..4].copy_from_slice(&fde_body_len);
        fde[4..8].copy_from_slice(&pointer.to_le_bytes());
        fde[8..16].copy_from_slice(&function.code_rva.to_le_bytes());
        fde[16..24].copy_from_slice(&u64::from(function.code_size).to_le_bytes());
        fde[24] = 8;
        fde[25..33].copy_from_slice(&lsda_at.to_le_bytes());
        output.extend_from_slice(&fde);
    }
    for function in functions {
        let start = function.landing_start as usize;
        let count = function.landing_count as usize;
        output.extend_from_slice(&(count as u32).to_le_bytes());
        for landing in &landings[start..start + count] {
            let mut rec = [0_u8; 16];
            rec[0..4].copy_from_slice(&landing.pc_start.to_le_bytes());
            rec[4..8].copy_from_slice(&landing.pc_end.to_le_bytes());
            rec[8..12].copy_from_slice(&landing.landing_pc.to_le_bytes());
            rec[12..16].copy_from_slice(&landing.cleanup.to_le_bytes());
            output.extend_from_slice(&rec);
        }
    }
}

fn write_windows(
    output: &mut Vec<u8>,
    functions: &[UnwindFunction],
    landings: &[Landing],
    saves: &[&[(u8, u32)]],
) -> Result<(), String> {
    output.extend_from_slice(&(functions.len() as u32).to_le_bytes());
    let pdata_base = output.len();
    output.resize(pdata_base + functions.len() * 12, 0);
    let xdata_base = output.len();
    let mut codes = Vec::with_capacity(8);
    for (index, function) in functions.iter().enumerate() {
        let info_at =
            u32::try_from(output.len() - xdata_base).map_err(|_| "展开信息偏移溢出".to_owned())?;
        let begin =
            u32::try_from(function.code_rva).map_err(|_| "代码 RVA 超过 PE 32 位".to_owned())?;
        let end = function
            .code_rva
            .checked_add(u64::from(function.code_size))
            .ok_or_else(|| "展开函数代码范围溢出".to_owned())?;
        let end = u32::try_from(end).map_err(|_| "代码结束 RVA 超过 PE 32 位".to_owned())?;
        let slot = pdata_base + index * 12;
        output[slot..slot + 4].copy_from_slice(&begin.to_le_bytes());
        output[slot + 4..slot + 8].copy_from_slice(&end.to_le_bytes());
        output[slot + 8..slot + 12].copy_from_slice(&info_at.to_le_bytes());
        write_unwind_info(output, function, saves[index], &mut codes)?;
        let start = function.landing_start as usize;
        let count = function.landing_count as usize;
        for landing in &landings[start..start + count] {
            output.extend_from_slice(&landing.pc_start.to_le_bytes());
            output.extend_from_slice(&landing.pc_end.to_le_bytes());
            output.extend_from_slice(&landing.landing_pc.to_le_bytes());
            output.extend_from_slice(&landing.cleanup.to_le_bytes());
        }
    }
    Ok(())
}

/// 单条 Windows `UNWIND_CODE` 最多占 4 字节（2 个槽），使用定长栈数组避免逐条堆分配。
#[derive(Clone, Copy)]
struct SmallUnwindCode {
    len: u8,
    bytes: [u8; 4],
}

fn write_unwind_info(
    output: &mut Vec<u8>,
    function: &UnwindFunction,
    saves: &[(u8, u32)],
    codes: &mut Vec<SmallUnwindCode>,
) -> Result<(), String> {
    codes.clear();
    if function.frame_size > 0 {
        push_alloc(codes, function.frame_size, saves.len() as u8 + 1)?;
    }
    for (index, (register, offset)) in saves.iter().enumerate() {
        let prolog = u8::try_from(saves.len() - index).unwrap_or(1);
        push_save(codes, prolog, *register, *offset)?;
    }
    codes.sort_by(|left, right| right.bytes[0].cmp(&left.bytes[0]));
    let nodes = codes
        .iter()
        .map(|code| usize::from(code.len))
        .sum::<usize>()
        / 2;
    if nodes > 255 {
        return Err("UNWIND_INFO 代码数超过 255".to_owned());
    }
    let flags = u8::from(function.landing_count != 0);
    let prolog_size = codes.first().map_or(0, |code| code.bytes[0]);
    let start = output.len();
    output.extend_from_slice(&[(flags << 3) | 1, prolog_size, nodes as u8, 0]);
    for code in codes.iter() {
        output.extend_from_slice(&code.bytes[..usize::from(code.len)]);
    }
    let written = output.len() - start;
    let rem = written % 4;
    if rem != 0 {
        output.resize(output.len() + (4 - rem), 0);
    }
    Ok(())
}

fn push_alloc(codes: &mut Vec<SmallUnwindCode>, frame_size: u32, offset: u8) -> Result<(), String> {
    if !frame_size.is_multiple_of(8) {
        return Err("帧大小不能被 UNWIND_INFO 描述".to_owned());
    }
    let slots = frame_size / 8;
    if slots <= 16 {
        codes.push(SmallUnwindCode {
            len: 2,
            bytes: [offset, ((slots - 1) << 4) as u8 | 2, 0, 0],
        });
        return Ok(());
    }
    if slots > u32::from(u16::MAX) {
        return Err("帧大小超过 UNWIND_INFO 上限".to_owned());
    }
    let lo = (slots as u16).to_le_bytes();
    codes.push(SmallUnwindCode {
        len: 4,
        bytes: [offset, 1, lo[0], lo[1]],
    });
    Ok(())
}

fn push_save(
    codes: &mut Vec<SmallUnwindCode>,
    offset: u8,
    register: u8,
    slot: u32,
) -> Result<(), String> {
    if !slot.is_multiple_of(8) {
        return Err("保存槽偏移不是 8 的倍数".to_owned());
    }
    let scaled = slot / 8;
    if scaled > u32::from(u16::MAX) {
        return Err("保存槽偏移超过 UNWIND_INFO 上限".to_owned());
    }
    let lo = (scaled as u16).to_le_bytes();
    codes.push(SmallUnwindCode {
        len: 4,
        bytes: [offset, (register << 4) | 4, lo[0], lo[1]],
    });
    Ok(())
}
