//! `FragmentPayload` 的零 serde 直读规范二进制解码器。
//!
//! 严格对应 `gugu_base::canonical` 的位置小端二进制格式（结构体按声明序拼接、变长序列/字符串
//! 带 `u64` 长度前缀、定长元组/定长数组带 `u64` 长度前缀、枚举带 `u16` 判别值、`Option` 带
//! `u8` 判别值），在单遍解码中完成精确容量预分配（零扩容浪费）与 `FragmentFacts` 融合统计。

use super::codegen::{
    FragmentPayload, FramePayload, PointPayload, SitePayload, SmallU32, StatsPayload, ValuePayload,
};
use super::inst::{
    ColdEdge, ColdEdgeKind, ConstraintKind, RegisterConstraint, RelocKind, RelocTarget, Relocation,
};
use super::installed::FragmentFacts;
use super::reg::{Gpr, Reg, Xmm};
use crate::gir::body::{ScopeId, SourceInfo};
use crate::hir::Location;
use crate::lir::body::Symbol;

/// 单遍直读规范二进制并同步产出扁平池 `FragmentPayload` 与 `FragmentFacts`。
pub(super) fn decode_fragment_with_facts(
    raw: &[u8],
) -> Result<(FragmentPayload, FragmentFacts), ()> {
    let mut r = Cursor { bytes: raw };
    let schema = r.read_u32()?;
    let target = r.read_string()?;
    let instance = r.read_bytes32()?;
    let encoder_fingerprint = r.read_bytes32()?;
    let symbol = r.read_string()?;
    let (symbols, runtime_symbols_range) = r.read_vec_string_with_runtime_range()?;
    let rel8_count = r.read_u32()?;
    let hot_block_count = r.read_u32()?;
    let cold_block_count = r.read_u32()?;
    let abi_integer_args = r.read_u32()?;
    let abi_float_args = r.read_u32()?;
    let abi_stack_slots = r.read_u32()?;
    let sret = r.read_bool()?;
    let frame = r.read_frame()?;
    let (points, point_outgoing_roots) = r.read_points()?;
    let (values, value_segments) = r.read_values()?;
    let stats = r.read_stats()?;

    let mut facts = FragmentFacts {
        is_instance_symbol: super::mangle::matches_instance(&symbol, &instance),
        runtime_symbols_range,
        ..FragmentFacts::default()
    };
    let (sites, site_u32_pool, site_constraints, site_cold_edges) = r.read_sites(&mut facts)?;
    let bytes = r.read_vec_u8()?;
    let relocations = r.read_relocations(&mut facts)?;
    let fingerprint = r.read_bytes32()?;
    if !r.bytes.is_empty() {
        return Err(());
    }
    let fragment = FragmentPayload {
        schema,
        target,
        instance,
        encoder_fingerprint,
        symbol,
        symbols,
        rel8_count,
        hot_block_count,
        cold_block_count,
        abi_integer_args,
        abi_float_args,
        abi_stack_slots,
        sret,
        frame,
        points,
        values,
        stats,
        sites,
        bytes,
        relocations,
        fingerprint,
        point_outgoing_roots,
        value_segments,
        site_u32_pool,
        site_constraints,
        site_cold_edges,
    };
    Ok((fragment, facts))
}

struct Cursor<'a> {
    bytes: &'a [u8],
}

type DecodedPoints = (Vec<PointPayload>, Box<[(u32, u8, u32)]>);
type DecodedValues = (Vec<ValuePayload>, Box<[(u32, u32, i64)]>);
type DecodedSites = (
    Vec<SitePayload>,
    Box<[u32]>,
    Box<[RegisterConstraint]>,
    Box<[ColdEdge]>,
);

impl<'a> Cursor<'a> {
    #[inline(always)]
    fn take(&mut self, len: usize) -> Result<&'a [u8], ()> {
        let (head, tail) = self.bytes.split_at_checked(len).ok_or(())?;
        self.bytes = tail;
        Ok(head)
    }

    #[inline(always)]
    fn read_u8(&mut self) -> Result<u8, ()> {
        Ok(self.take(1)?[0])
    }

    #[inline(always)]
    fn read_bool(&mut self) -> Result<bool, ()> {
        match self.read_u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(()),
        }
    }

    #[inline(always)]
    fn read_u16(&mut self) -> Result<u16, ()> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }

    #[inline(always)]
    fn read_u32(&mut self) -> Result<u32, ()> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    #[inline(always)]
    fn read_u64(&mut self) -> Result<u64, ()> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }

    #[inline(always)]
    fn read_i64(&mut self) -> Result<i64, ()> {
        Ok(i64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }

    #[inline(always)]
    fn read_len(&mut self) -> Result<usize, ()> {
        usize::try_from(self.read_u64()?).map_err(|_| ())
    }

    #[inline]
    fn read_bytes32(&mut self) -> Result<[u8; 32], ()> {
        let buf = self.take(40)?;
        if buf[..8] != 32_u64.to_le_bytes() {
            return Err(());
        }
        Ok(buf[8..40].try_into().unwrap())
    }

    #[inline(always)]
    fn read_opt_u32(&mut self) -> Result<Option<u32>, ()> {
        match self.read_u8()? {
            0 => Ok(None),
            1 => Ok(Some(self.read_u32()?)),
            _ => Err(()),
        }
    }

    #[inline(always)]
    fn read_str(&mut self) -> Result<&'a str, ()> {
        let len = self.read_len()?;
        let slice = self.take(len)?;
        std::str::from_utf8(slice).map_err(|_| ())
    }

    #[inline(always)]
    fn read_string(&mut self) -> Result<String, ()> {
        let s = self.read_str()?;
        if s.is_empty() {
            Ok(String::new())
        } else {
            Ok(s.to_owned())
        }
    }

    #[inline(always)]
    fn read_boxed_str(&mut self) -> Result<Box<str>, ()> {
        Ok(Box::from(self.read_str()?))
    }

    #[inline]
    fn read_vec_u8(&mut self) -> Result<Vec<u8>, ()> {
        let len = self.read_len()?;
        if len == 0 {
            return Ok(Vec::new());
        }
        Ok(self.take(len)?.to_vec())
    }

    #[inline]
    fn read_u32_into(&mut self, pool: &mut Vec<u32>) -> Result<(u32, u32), ()> {
        let len = self.read_len()?;
        let start = u32::try_from(pool.len()).map_err(|_| ())?;
        if len == 0 {
            return Ok((start, start));
        }
        let byte_len = len.checked_mul(4).ok_or(())?;
        let slice = self.take(byte_len)?;
        if len == 1 {
            pool.push(u32::from_le_bytes(slice.try_into().unwrap()));
        } else {
            pool.extend(
                slice
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|chunk| u32::from_le_bytes(*chunk)),
            );
        }
        let end = u32::try_from(pool.len()).map_err(|_| ())?;
        Ok((start, end))
    }

    #[inline]
    fn read_small_u32(&mut self) -> Result<SmallU32, ()> {
        let len = self.read_len()?;
        match len {
            0 => Ok(SmallU32::empty()),
            1 => {
                let s = self.take(4)?;
                Ok(SmallU32::Inline {
                    len: 1,
                    data: [u32::from_le_bytes(s.try_into().unwrap()), 0, 0],
                })
            }
            2 => {
                let s = self.take(8)?;
                Ok(SmallU32::Inline {
                    len: 2,
                    data: [
                        u32::from_le_bytes(s[0..4].try_into().unwrap()),
                        u32::from_le_bytes(s[4..8].try_into().unwrap()),
                        0,
                    ],
                })
            }
            3 => {
                let s = self.take(12)?;
                Ok(SmallU32::Inline {
                    len: 3,
                    data: [
                        u32::from_le_bytes(s[0..4].try_into().unwrap()),
                        u32::from_le_bytes(s[4..8].try_into().unwrap()),
                        u32::from_le_bytes(s[8..12].try_into().unwrap()),
                    ],
                })
            }
            _ => {
                let byte_len = len.checked_mul(4).ok_or(())?;
                let slice = self.take(byte_len)?;
                let mut out = Vec::with_capacity(len);
                out.extend(
                    slice
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|chunk| u32::from_le_bytes(*chunk)),
                );
                Ok(SmallU32::Heap(out.into_boxed_slice()))
            }
        }
    }

    fn read_vec_string_with_runtime_range(&mut self) -> Result<(Vec<String>, (u16, u16)), ()> {
        let len = self.read_len()?;
        if len == 0 {
            return Ok((Vec::new(), (0, 0)));
        }
        let min_bytes = len.checked_mul(8).ok_or(())?;
        if min_bytes > self.bytes.len() {
            return Err(());
        }
        let mut out = Vec::with_capacity(len);
        let overflow = len >= usize::from(u16::MAX);
        let mut first: Option<u16> = None;
        let mut last_end: u16 = 0;
        for idx in 0..len {
            let s = self.read_string()?;
            if !overflow && s.starts_with("__gugu_runtime_") {
                let idx_u16 = idx as u16;
                if first.is_none() {
                    first = Some(idx_u16);
                }
                last_end = idx_u16 + 1;
            }
            out.push(s);
        }
        let range = if overflow {
            (0, u16::MAX)
        } else {
            match first {
                Some(start) => (start, last_end),
                None => (0, 0),
            }
        };
        Ok((out, range))
    }

    fn read_frame(&mut self) -> Result<FramePayload, ()> {
        let head = self.take(24)?;
        let frame_size = u32::from_le_bytes(head[0..4].try_into().unwrap());
        let payload_bytes = u32::from_le_bytes(head[4..8].try_into().unwrap());
        let outgoing_bytes = u32::from_le_bytes(head[8..12].try_into().unwrap());
        let required_frame = u32::from_le_bytes(head[12..16].try_into().unwrap());
        let entry_required_frame = u32::from_le_bytes(head[16..20].try_into().unwrap());
        let max_leaf_reserve = u32::from_le_bytes(head[20..24].try_into().unwrap());

        let locals_len = self.read_len()?;
        let locals = if locals_len == 0 {
            Vec::new()
        } else {
            let slice = self.take(locals_len.checked_mul(20).ok_or(())?)?;
            let mut out = Vec::with_capacity(locals_len);
            for chunk in slice.as_chunks::<20>().0 {
                if chunk[..8] != 3_u64.to_le_bytes() {
                    return Err(());
                }
                out.push((
                    u32::from_le_bytes(chunk[8..12].try_into().unwrap()),
                    u32::from_le_bytes(chunk[12..16].try_into().unwrap()),
                    u32::from_le_bytes(chunk[16..20].try_into().unwrap()),
                ));
            }
            out
        };

        let init_len = self.read_len()?;
        let init_bases = if init_len == 0 {
            Vec::new()
        } else {
            if init_len > self.bytes.len() {
                return Err(());
            }
            let mut out = Vec::with_capacity(init_len);
            for _ in 0..init_len {
                out.push(self.read_opt_u32()?);
            }
            out
        };

        let spill_len = self.read_len()?;
        let spill_slots = if spill_len == 0 {
            Vec::new()
        } else {
            let slice = self.take(spill_len.checked_mul(21).ok_or(())?)?;
            let mut out = Vec::with_capacity(spill_len);
            for chunk in slice.as_chunks::<21>().0 {
                if chunk[..8] != 4_u64.to_le_bytes() {
                    return Err(());
                }
                out.push((
                    u32::from_le_bytes(chunk[8..12].try_into().unwrap()),
                    u32::from_le_bytes(chunk[12..16].try_into().unwrap()),
                    u32::from_le_bytes(chunk[16..20].try_into().unwrap()),
                    chunk[20],
                ));
            }
            out
        };

        let scratch_offset = self.read_opt_u32()?;

        let save_len = self.read_len()?;
        let save_offsets = if save_len == 0 {
            Vec::new()
        } else {
            let slice = self.take(save_len.checked_mul(13).ok_or(())?)?;
            let mut out = Vec::with_capacity(save_len);
            for chunk in slice.as_chunks::<13>().0 {
                if chunk[..8] != 2_u64.to_le_bytes() {
                    return Err(());
                }
                out.push((
                    chunk[8],
                    u32::from_le_bytes(chunk[9..13].try_into().unwrap()),
                ));
            }
            out
        };

        let checked = self.read_bool()?;
        Ok(FramePayload {
            frame_size,
            payload_bytes,
            outgoing_bytes,
            required_frame,
            entry_required_frame,
            max_leaf_reserve,
            locals,
            init_bases,
            spill_slots,
            scratch_offset,
            save_offsets,
            checked,
        })
    }

    fn read_points(&mut self) -> Result<DecodedPoints, ()> {
        let len = self.read_len()?;
        if len == 0 {
            return Ok((Vec::new(), Box::from([])));
        }
        let min_bytes = len.checked_mul(30).ok_or(())?;
        if min_bytes > self.bytes.len() {
            return Err(());
        }
        // 轻量预扫描精确统计总 outgoing_roots 数量，避免 grow 与 into_boxed_slice 二次 realloc。
        let mut total_roots = 0_usize;
        {
            let mut scan = self.bytes;
            for _ in 0..len {
                if scan.len() < 30 {
                    return Err(());
                }
                let roots_len =
                    usize::try_from(u64::from_le_bytes(scan[22..30].try_into().unwrap()))
                        .map_err(|_| ())?;
                let step = roots_len
                    .checked_mul(17)
                    .and_then(|n| n.checked_add(30))
                    .ok_or(())?;
                if step > scan.len() {
                    return Err(());
                }
                total_roots = total_roots.checked_add(roots_len).ok_or(())?;
                scan = &scan[step..];
            }
        }
        let mut out = Vec::with_capacity(len);
        let mut roots_pool: Vec<(u32, u8, u32)> = Vec::with_capacity(total_roots);
        for _ in 0..len {
            let head = self.take(22)?;
            let site = u32::from_le_bytes(head[0..4].try_into().unwrap());
            let kind = head[4];
            let use_slot = u32::from_le_bytes(head[5..9].try_into().unwrap());
            let def_slot = u32::from_le_bytes(head[9..13].try_into().unwrap());
            let clobber_gpr = u32::from_le_bytes(head[13..17].try_into().unwrap());
            let clobber_xmm = u32::from_le_bytes(head[17..21].try_into().unwrap());
            let pointer_spill = match head[21] {
                0 => false,
                1 => true,
                _ => return Err(()),
            };
            let roots_len = self.read_len()?;
            let r_start = u32::try_from(roots_pool.len()).map_err(|_| ())?;
            if roots_len > 0 {
                let slice = self.take(roots_len.checked_mul(17).ok_or(())?)?;
                for chunk in slice.as_chunks::<17>().0 {
                    if chunk[..8] != 3_u64.to_le_bytes() {
                        return Err(());
                    }
                    roots_pool.push((
                        u32::from_le_bytes(chunk[8..12].try_into().unwrap()),
                        chunk[12],
                        u32::from_le_bytes(chunk[13..17].try_into().unwrap()),
                    ));
                }
            }
            let r_end = u32::try_from(roots_pool.len()).map_err(|_| ())?;
            out.push(PointPayload {
                site,
                kind,
                use_slot,
                def_slot,
                clobber_gpr,
                clobber_xmm,
                pointer_spill,
                outgoing_roots: (r_start, r_end),
            });
        }
        Ok((out, roots_pool.into_boxed_slice()))
    }

    fn read_values(&mut self) -> Result<DecodedValues, ()> {
        let len = self.read_len()?;
        if len == 0 {
            return Ok((Vec::new(), Box::from([])));
        }
        let min_bytes = len.checked_mul(30).ok_or(())?;
        if min_bytes > self.bytes.len() {
            return Err(());
        }
        // 轻量预扫描精确统计总 segment 数量：单次 exact 分配，零扩容且 `into_boxed_slice` 零缩容拷贝。
        let mut total_segs = 0_usize;
        {
            let mut scan = self.bytes;
            for _ in 0..len {
                if scan.len() < 30 {
                    return Err(());
                }
                let seg_len = usize::try_from(u64::from_le_bytes(scan[22..30].try_into().unwrap()))
                    .map_err(|_| ())?;
                let step = seg_len
                    .checked_mul(24)
                    .and_then(|n| n.checked_add(30))
                    .ok_or(())?;
                if step > scan.len() {
                    return Err(());
                }
                total_segs = total_segs.checked_add(seg_len).ok_or(())?;
                scan = &scan[step..];
            }
        }
        let mut out = Vec::with_capacity(len);
        let mut seg_pool: Vec<(u32, u32, i64)> = Vec::with_capacity(total_segs);
        const TWO_LE: [u8; 8] = 2_u64.to_le_bytes();
        const THREE_LE: [u8; 8] = 3_u64.to_le_bytes();
        for _ in 0..len {
            let head = self.take(30)?;
            let value = u32::from_le_bytes(head[0..4].try_into().unwrap());
            let class = head[4];
            let root = head[5];
            if head[6..14] != TWO_LE {
                return Err(());
            }
            let range = (
                u32::from_le_bytes(head[14..18].try_into().unwrap()),
                u32::from_le_bytes(head[18..22].try_into().unwrap()),
            );
            let seg_len = usize::try_from(u64::from_le_bytes(head[22..30].try_into().unwrap()))
                .map_err(|_| ())?;
            let seg_start = u32::try_from(seg_pool.len()).map_err(|_| ())?;
            if seg_len == 1 {
                let chunk = self.take(24)?;
                if chunk[..8] != THREE_LE {
                    return Err(());
                }
                seg_pool.push((
                    u32::from_le_bytes(chunk[8..12].try_into().unwrap()),
                    u32::from_le_bytes(chunk[12..16].try_into().unwrap()),
                    i64::from_le_bytes(chunk[16..24].try_into().unwrap()),
                ));
            } else if seg_len > 1 {
                let slice = self.take(seg_len.checked_mul(24).ok_or(())?)?;
                for chunk in slice.as_chunks::<24>().0 {
                    if chunk[..8] != THREE_LE {
                        return Err(());
                    }
                    seg_pool.push((
                        u32::from_le_bytes(chunk[8..12].try_into().unwrap()),
                        u32::from_le_bytes(chunk[12..16].try_into().unwrap()),
                        i64::from_le_bytes(chunk[16..24].try_into().unwrap()),
                    ));
                }
            }
            let seg_end = u32::try_from(seg_pool.len()).map_err(|_| ())?;
            out.push(ValuePayload {
                value,
                class,
                root,
                range,
                segments: (seg_start, seg_end),
            });
        }
        Ok((out, seg_pool.into_boxed_slice()))
    }

    fn read_stats(&mut self) -> Result<StatsPayload, ()> {
        let buf = self.take(52)?;
        let w = |i: usize| u32::from_le_bytes(buf[i * 4..i * 4 + 4].try_into().unwrap());
        Ok(StatsPayload {
            peak_live_gpr: w(0),
            peak_live_xmm: w(1),
            spill_slot_count: w(2),
            spill_bytes: w(3),
            spill_stores: w(4),
            reloads: w(5),
            rematerializations: w(6),
            copy_moves: w(7),
            copy_cycles: w(8),
            call_sites: w(9),
            safepoint_spills: w(10),
            allocated_values: w(11),
            frame_size_max: w(12),
        })
    }

    fn read_sites(&mut self, facts: &mut FragmentFacts) -> Result<DecodedSites, ()> {
        let len = self.read_len()?;
        if len == 0 {
            return Ok((Vec::new(), Box::from([]), Box::from([]), Box::from([])));
        }
        let min_bytes = len.checked_mul(133).ok_or(())?;
        if min_bytes > self.bytes.len() {
            return Err(());
        }
        let mut out = Vec::with_capacity(len);
        let mut u32_pool: Vec<u32> = Vec::with_capacity(len.saturating_mul(2));
        let mut constraints_pool: Vec<RegisterConstraint> = Vec::new();
        let mut cold_edges_pool: Vec<ColdEdge> = Vec::new();
        const TWO_LE: [u8; 8] = 2_u64.to_le_bytes();
        for _ in 0..len {
            let head = self.take(8)?;
            let block = u32::from_le_bytes(head[0..4].try_into().unwrap());
            let instruction = u32::from_le_bytes(head[4..8].try_into().unwrap());
            let op = self.read_string()?;
            let operands = self.read_u32_into(&mut u32_pool)?;
            let results = self.read_u32_into(&mut u32_pool)?;
            let line = self.read_boxed_str()?;
            // 连续读取 `bytes: (u32, u32)` (16B) + `relocations: (u32, u32)` (16B) + `instructions: u32` (4B)。
            let mid = self.take(36)?;
            if mid[0..8] != TWO_LE || mid[16..24] != TWO_LE {
                return Err(());
            }
            let bytes = (
                u32::from_le_bytes(mid[8..12].try_into().unwrap()),
                u32::from_le_bytes(mid[12..16].try_into().unwrap()),
            );
            let relocations = (
                u32::from_le_bytes(mid[24..28].try_into().unwrap()),
                u32::from_le_bytes(mid[28..32].try_into().unwrap()),
            );
            let instructions = u32::from_le_bytes(mid[32..36].try_into().unwrap());
            let constraints = self.read_constraints_into(&mut constraints_pool)?;
            let cold_edges = self.read_cold_edges_into(&mut cold_edges_pool)?;
            // 连续读取 `clobbers: (u32, u32)` (16B) + `points: (u32, u32)` (16B)。
            let tail = self.take(32)?;
            if tail[0..8] != TWO_LE || tail[16..24] != TWO_LE {
                return Err(());
            }
            let clobbers = (
                u32::from_le_bytes(tail[8..12].try_into().unwrap()),
                u32::from_le_bytes(tail[12..16].try_into().unwrap()),
            );
            let points = (
                u32::from_le_bytes(tail[24..28].try_into().unwrap()),
                u32::from_le_bytes(tail[28..32].try_into().unwrap()),
            );
            let call_return_pcs = self.read_small_u32()?;
            let morestack_pc = self.read_opt_u32()?;

            facts.instruction_count = facts.instruction_count.saturating_add(instructions);
            facts.cold_edge_count = facts
                .cold_edge_count
                .saturating_add(cold_edges.1.saturating_sub(cold_edges.0));
            if op == "DecodeCompressedRef" {
                facts.decode_sequence_bytes = facts
                    .decode_sequence_bytes
                    .saturating_add(bytes.1.saturating_sub(bytes.0));
            }
            out.push(SitePayload {
                block,
                instruction,
                op,
                operands,
                results,
                line,
                bytes,
                relocations,
                instructions,
                constraints,
                cold_edges,
                clobbers,
                points,
                call_return_pcs,
                morestack_pc,
            });
        }
        Ok((
            out,
            u32_pool.into_boxed_slice(),
            constraints_pool.into_boxed_slice(),
            cold_edges_pool.into_boxed_slice(),
        ))
    }

    fn read_constraints_into(
        &mut self,
        pool: &mut Vec<RegisterConstraint>,
    ) -> Result<(u32, u32), ()> {
        let len = self.read_len()?;
        let start = u32::try_from(pool.len()).map_err(|_| ())?;
        if len == 0 {
            return Ok((start, start));
        }
        let min_bytes = len.checked_mul(10).ok_or(())?;
        if min_bytes > self.bytes.len() {
            return Err(());
        }
        pool.reserve(len);
        for _ in 0..len {
            let offset = self.read_u32()?;
            let register = self.read_reg()?;
            let kind = match self.read_u16()? {
                0 => ConstraintKind::ByteEncodable,
                _ => return Err(()),
            };
            pool.push(RegisterConstraint {
                offset,
                register,
                kind,
            });
        }
        let end = u32::try_from(pool.len()).map_err(|_| ())?;
        Ok((start, end))
    }

    fn read_reg(&mut self) -> Result<Reg, ()> {
        match self.read_u16()? {
            0 => Ok(Reg::Gpr(match self.read_u16()? {
                0 => Gpr::Rax,
                1 => Gpr::Rcx,
                2 => Gpr::Rdx,
                3 => Gpr::Rbx,
                4 => Gpr::Rsp,
                5 => Gpr::Rbp,
                6 => Gpr::Rsi,
                7 => Gpr::Rdi,
                8 => Gpr::R8,
                9 => Gpr::R9,
                10 => Gpr::R10,
                11 => Gpr::R11,
                12 => Gpr::R12,
                13 => Gpr::R13,
                14 => Gpr::R14,
                15 => Gpr::R15,
                _ => return Err(()),
            })),
            1 => Ok(Reg::Xmm(match self.read_u16()? {
                0 => Xmm::Xmm0,
                1 => Xmm::Xmm1,
                2 => Xmm::Xmm2,
                3 => Xmm::Xmm3,
                4 => Xmm::Xmm4,
                5 => Xmm::Xmm5,
                6 => Xmm::Xmm6,
                7 => Xmm::Xmm7,
                8 => Xmm::Xmm8,
                9 => Xmm::Xmm9,
                10 => Xmm::Xmm10,
                11 => Xmm::Xmm11,
                12 => Xmm::Xmm12,
                13 => Xmm::Xmm13,
                14 => Xmm::Xmm14,
                15 => Xmm::Xmm15,
                _ => return Err(()),
            })),
            2 => Ok(Reg::Virtual(self.read_u32()?)),
            _ => Err(()),
        }
    }

    fn read_cold_edges_into(&mut self, pool: &mut Vec<ColdEdge>) -> Result<(u32, u32), ()> {
        let len = self.read_len()?;
        let start = u32::try_from(pool.len()).map_err(|_| ())?;
        if len == 0 {
            return Ok((start, start));
        }
        let slice = self.take(len.checked_mul(26).ok_or(())?)?;
        pool.reserve(len);
        for chunk in slice.as_chunks::<26>().0 {
            pool.push(decode_cold_edge_slice(chunk)?);
        }
        let end = u32::try_from(pool.len()).map_err(|_| ())?;
        Ok((start, end))
    }

    fn read_relocations(&mut self, facts: &mut FragmentFacts) -> Result<Vec<Relocation>, ()> {
        let len = self.read_len()?;
        if len == 0 {
            return Ok(Vec::new());
        }
        let min_bytes = len.checked_mul(16).ok_or(())?;
        if min_bytes > self.bytes.len() {
            return Err(());
        }
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            let offset = self.read_u32()?;
            let kind = match self.read_u16()? {
                0 => RelocKind::PcRel32,
                1 => {
                    facts.abs64_reloc_count = facts.abs64_reloc_count.saturating_add(1);
                    RelocKind::Abs64
                }
                2 => RelocKind::Rva32,
                _ => return Err(()),
            };
            let target = match self.read_u16()? {
                0 => {
                    let symbol = self.read_symbol(facts)?;
                    RelocTarget::Lir(symbol)
                }
                1 => RelocTarget::CageControl,
                2 => {
                    let chunk = self.take(26)?;
                    RelocTarget::Cold(decode_cold_edge_slice(chunk)?)
                }
                _ => return Err(()),
            };
            let addend = self.read_i64()?;
            out.push(Relocation {
                offset,
                kind,
                target,
                addend,
            });
        }
        Ok(out)
    }

    fn read_symbol(&mut self, facts: &mut FragmentFacts) -> Result<Symbol, ()> {
        match self.read_u16()? {
            0 => Ok(Symbol::Instance(self.read_bytes32()?)),
            1 => {
                let target = self.read_bytes32()?;
                let has_environment = self.read_bool()?;
                Ok(Symbol::FunctionAdapter {
                    target,
                    has_environment,
                })
            }
            2 => {
                let key = self.read_bytes32()?;
                let name = self.read_string()?;
                if name == "__gugu_iat_BCryptGenRandom" {
                    facts.has_bcrypt_iat = true;
                } else if name.starts_with("__gugu_runtime_") {
                    facts.fs_native_mask |= super::fs_native::optional_target_bit(&key, &name);
                }
                Ok(Symbol::External { key, name })
            }
            3 => {
                facts.has_world_reloc_tables = true;
                let key = self.read_bytes32()?;
                let thread_local = self.read_bool()?;
                let bytes = self.read_u64()?;
                Ok(Symbol::Global {
                    key,
                    thread_local,
                    bytes,
                })
            }
            4 => {
                facts.has_world_reloc_tables = true;
                Ok(Symbol::TypeDescriptor(self.read_bytes32()?))
            }
            5 => {
                facts.has_type_records = true;
                Ok(Symbol::TypeRecords)
            }
            6 => {
                facts.has_type_names = true;
                Ok(Symbol::TypeNames)
            }
            7 => {
                facts.has_world_reloc_tables = true;
                let interface = self.read_bytes32()?;
                let concrete = self.read_bytes32()?;
                Ok(Symbol::Vtable {
                    interface,
                    concrete,
                })
            }
            8 => Ok(Symbol::Data(self.read_u32()?)),
            _ => Err(()),
        }
    }
}

#[inline]
fn decode_cold_edge_slice(chunk: &[u8]) -> Result<ColdEdge, ()> {
    let kind = match u16::from_le_bytes(chunk[0..2].try_into().unwrap()) {
        0 => ColdEdgeKind::CompressionDecodeRejected,
        1 => ColdEdgeKind::Trap,
        _ => return Err(()),
    };
    let location = Location {
        source: u32::from_le_bytes(chunk[2..6].try_into().unwrap()),
        start: u32::from_le_bytes(chunk[6..10].try_into().unwrap()),
        end: u32::from_le_bytes(chunk[10..14].try_into().unwrap()),
        expansion: u32::from_le_bytes(chunk[14..18].try_into().unwrap()),
    };
    let scope = ScopeId(u32::from_le_bytes(chunk[18..22].try_into().unwrap()));
    let site = u32::from_le_bytes(chunk[22..26].try_into().unwrap());
    Ok(ColdEdge {
        kind,
        source: SourceInfo { location, scope },
        site,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::x64::codegen::CODEGEN_SCHEMA;

    #[test]
    fn direct_fragment_decoder_matches_canonical_from_slice_and_facts() {
        let mut fragment = FragmentPayload {
            schema: CODEGEN_SCHEMA,
            target: "x86_64-linux".to_owned(),
            instance: [0x11; 32],
            encoder_fingerprint: [0x22; 32],
            symbol: crate::x64::mangle::mangle_instance(&[0x11; 32]),
            symbols: vec![
                "__gugu_iat_BCryptGenRandom".to_owned(),
                crate::x64::mangle::runtime_cached("net_call").to_owned(),
            ],
            rel8_count: 2,
            hot_block_count: 3,
            cold_block_count: 1,
            abi_integer_args: 2,
            abi_float_args: 1,
            abi_stack_slots: 0,
            sret: true,
            frame: FramePayload {
                frame_size: 40,
                payload_bytes: 32,
                outgoing_bytes: 8,
                required_frame: 40,
                entry_required_frame: 48,
                max_leaf_reserve: 16,
                locals: vec![(0, 8, 8), (8, 16, 8)],
                init_bases: vec![None, Some(24)],
                spill_slots: vec![(32, 8, 8, 1)],
                scratch_offset: Some(16),
                save_offsets: vec![(5, 32), (12, 24)],
                checked: true,
            },
            points: vec![PointPayload {
                site: 0,
                kind: 1,
                use_slot: 2,
                def_slot: 3,
                clobber_gpr: 0xff,
                clobber_xmm: 0x3,
                pointer_spill: true,
                outgoing_roots: (0, 2),
            }],
            values: vec![ValuePayload {
                value: 0,
                class: 0,
                root: 1,
                range: (0, 8),
                segments: (0, 2),
            }],
            stats: StatsPayload {
                peak_live_gpr: 4,
                peak_live_xmm: 2,
                spill_slot_count: 1,
                spill_bytes: 8,
                spill_stores: 1,
                reloads: 2,
                rematerializations: 0,
                copy_moves: 3,
                copy_cycles: 1,
                call_sites: 2,
                safepoint_spills: 1,
                allocated_values: 5,
                frame_size_max: 40,
            },
            sites: vec![SitePayload {
                block: 0,
                instruction: 0,
                op: "DecodeCompressedRef".to_owned(),
                operands: (0, 2),
                results: (2, 3),
                line: "mov rax, rbx".into(),
                bytes: (0, 7),
                relocations: (0, 2),
                instructions: 3,
                constraints: (0, 3),
                cold_edges: (0, 1),
                clobbers: (1, 2),
                points: (0, 1),
                call_return_pcs: SmallU32::from_slice(&[5]),
                morestack_pc: Some(6),
            }],
            bytes: vec![0x90, 0x48, 0x89, 0xd8, 0xc3, 0x90, 0xc3],
            relocations: vec![
                Relocation {
                    offset: 0,
                    kind: RelocKind::PcRel32,
                    target: RelocTarget::Lir(Symbol::Instance([0x33; 32])),
                    addend: -4,
                },
                Relocation {
                    offset: 1,
                    kind: RelocKind::Abs64,
                    target: RelocTarget::Lir(Symbol::FunctionAdapter {
                        target: [0x44; 32],
                        has_environment: true,
                    }),
                    addend: 0,
                },
                Relocation {
                    offset: 2,
                    kind: RelocKind::Rva32,
                    target: RelocTarget::Lir(crate::x64::mangle::runtime_symbol("net_call")),
                    addend: 0,
                },
                Relocation {
                    offset: 2,
                    kind: RelocKind::PcRel32,
                    target: RelocTarget::Lir(Symbol::External {
                        key: [0x55; 32],
                        name: "__gugu_iat_BCryptGenRandom".to_owned(),
                    }),
                    addend: -4,
                },
                Relocation {
                    offset: 3,
                    kind: RelocKind::PcRel32,
                    target: RelocTarget::Lir(Symbol::Global {
                        key: [0x66; 32],
                        thread_local: false,
                        bytes: 16,
                    }),
                    addend: -4,
                },
                Relocation {
                    offset: 3,
                    kind: RelocKind::PcRel32,
                    target: RelocTarget::Lir(Symbol::TypeDescriptor([0x77; 32])),
                    addend: -4,
                },
                Relocation {
                    offset: 3,
                    kind: RelocKind::PcRel32,
                    target: RelocTarget::Lir(Symbol::TypeRecords),
                    addend: -4,
                },
                Relocation {
                    offset: 3,
                    kind: RelocKind::PcRel32,
                    target: RelocTarget::Lir(Symbol::TypeNames),
                    addend: -4,
                },
                Relocation {
                    offset: 3,
                    kind: RelocKind::PcRel32,
                    target: RelocTarget::Lir(Symbol::Vtable {
                        interface: [0x88; 32],
                        concrete: [0x99; 32],
                    }),
                    addend: -4,
                },
                Relocation {
                    offset: 3,
                    kind: RelocKind::PcRel32,
                    target: RelocTarget::Lir(Symbol::Data(7)),
                    addend: -4,
                },
                Relocation {
                    offset: 3,
                    kind: RelocKind::PcRel32,
                    target: RelocTarget::CageControl,
                    addend: -4,
                },
                Relocation {
                    offset: 3,
                    kind: RelocKind::PcRel32,
                    target: RelocTarget::Cold(ColdEdge {
                        kind: ColdEdgeKind::Trap,
                        source: SourceInfo {
                            location: Location {
                                source: 2,
                                start: 30,
                                end: 40,
                                expansion: 1,
                            },
                            scope: ScopeId(3),
                        },
                        site: 5,
                    }),
                    addend: -4,
                },
            ],
            fingerprint: [0; 32],
            point_outgoing_roots: Box::from([(0, 1, 0), (1, 2, 8)]),
            value_segments: Box::from([(0, 4, 0), (4, 8, -1)]),
            site_u32_pool: Box::from([0, 1, 2]),
            site_constraints: Box::from([
                RegisterConstraint {
                    offset: 1,
                    register: Reg::Gpr(Gpr::R11),
                    kind: ConstraintKind::ByteEncodable,
                },
                RegisterConstraint {
                    offset: 2,
                    register: Reg::Xmm(Xmm::Xmm7),
                    kind: ConstraintKind::ByteEncodable,
                },
                RegisterConstraint {
                    offset: 3,
                    register: Reg::Virtual(9),
                    kind: ConstraintKind::ByteEncodable,
                },
            ]),
            site_cold_edges: Box::from([ColdEdge {
                kind: ColdEdgeKind::CompressionDecodeRejected,
                source: SourceInfo {
                    location: Location {
                        source: 1,
                        start: 10,
                        end: 20,
                        expansion: 0,
                    },
                    scope: ScopeId(2),
                },
                site: 4,
            }]),
        };
        fragment.fingerprint = fragment.compute_fingerprint();
        let encoded = crate::canonical::to_vec(&fragment).expect("规范编码");
        let via_serde: FragmentPayload =
            crate::canonical::from_slice(&encoded).expect("serde 解码");
        let (via_direct, direct_facts) = decode_fragment_with_facts(&encoded).expect("直读解码");
        assert_eq!(via_direct, via_serde);
        assert_eq!(direct_facts, FragmentFacts::compute(&via_serde));
        assert!(direct_facts.is_instance_symbol);
        assert!(direct_facts.has_bcrypt_iat);
        assert!(direct_facts.has_type_records);
        assert!(direct_facts.has_type_names);
        assert!(direct_facts.has_world_reloc_tables);
        assert_ne!(direct_facts.fs_native_mask, 0);

        // 尾随字节与截断输入必须拒绝。
        let mut trailing = encoded.clone();
        trailing.push(0);
        assert!(decode_fragment_with_facts(&trailing).is_err());
        assert!(decode_fragment_with_facts(&encoded[..encoded.len() - 1]).is_err());
    }
}
