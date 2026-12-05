//! 在无分支、无调用的机器区域内拆分 spill 区间，边界以稳定栈槽衔接。
use super::{LiveInfo, Location, PhysReg, RegSet, RegisterFile, RegisterSegment, ValueAllocation};

#[derive(Clone, Copy, Debug)]
pub struct Access {
    pub value: u32,
    pub point: u32,
    pub read: bool,
    pub write: bool,
    /// 不提升时必须经临时寄存器完成的装载/写回数量。
    pub cost: u32,
}

#[derive(Clone, Copy)]
struct Candidate {
    value: usize,
    start: u32,
    end: u32,
    load: bool,
    store: bool,
    cost: u32,
}

/// 区域由架构适配器按真实机器分支、标签、调用和并行拷贝划分。
/// home 始终有效于区域边界；不依赖布局相邻块必然顺序执行。
pub fn run(
    live: &LiveInfo,
    values: &mut [ValueAllocation],
    regions: &[Vec<Access>],
    regs: &impl RegisterFile,
    available: RegSet,
) {
    // ValueId 稠密且上界为 values.len()，用数组索引汇总每个区域的触碰。
    let mut candidates: Vec<Option<Candidate>> = vec![None; values.len()];
    let mut touched = Vec::new();
    for region in regions {
        for access in region {
            let index = access.value as usize;
            debug_assert!(index < values.len());
            if !matches!(values[index].location(), Some(Location::Slot(_))) {
                continue;
            }
            let candidate = candidates[index].get_or_insert_with(|| {
                touched.push(index);
                Candidate {
                    value: index,
                    start: access.point * 2,
                    end: access.point * 2 + 1,
                    load: access.read,
                    store: false,
                    cost: 0,
                }
            });
            if candidate.start == access.point * 2 {
                candidate.load |= access.read;
            }
            candidate.end = access.point * 2 + 1;
            candidate.store |= access.write;
            candidate.cost = candidate.cost.saturating_add(access.cost);
        }
        let mut ordered: Vec<_> = touched
            .drain(..)
            .map(|index| candidates[index].take().unwrap())
            .filter(|candidate| {
                candidate.cost > u32::from(candidate.load) + u32::from(candidate.store)
            })
            .collect();
        ordered.sort_by_key(|candidate| {
            (
                std::cmp::Reverse(
                    candidate.cost - u32::from(candidate.load) - u32::from(candidate.store),
                ),
                candidate.value,
            )
        });
        for candidate in ordered {
            assign(candidate, live, values, regs, available);
        }
    }
    for value in values {
        value
            .registers
            .sort_unstable_by_key(|segment| segment.start);
    }
}

fn assign(
    candidate: Candidate,
    live: &LiveInfo,
    values: &mut [ValueAllocation],
    regs: &impl RegisterFile,
    available: RegSet,
) {
    let input = &live.values[candidate.value];
    let first = live
        .points
        .partition_point(|point| point.def_slot < candidate.start);
    let mut forbidden = RegSet(!available.0 | !input.allowed.0);
    for point in live.points[first..]
        .iter()
        .take_while(|point| point.use_slot <= candidate.end)
    {
        if point.pointer_spill || point.call {
            return;
        }
        forbidden = forbidden.union(point.mask);
    }
    for value in values.iter() {
        if value.covers(candidate.start, candidate.end)
            && let Some(Location::Reg(reg)) = value.location()
        {
            forbidden.0 |= 1_u64 << reg.0;
        }
        for segment in &value.registers {
            if segment.start <= candidate.end && segment.end >= candidate.start {
                forbidden.0 |= 1_u64 << segment.reg.0;
            }
        }
    }
    if let Some(&reg) = regs
        .pool(input.class, false)
        .iter()
        .find(|reg| !forbidden.contains(**reg))
    {
        debug_assert!(reg.0 < 64, "物理寄存器编号必须适配固定掩码");
        values[candidate.value].registers.push(RegisterSegment {
            start: candidate.start,
            end: candidate.end,
            reg: PhysReg(reg.0),
            load: candidate.load,
            store: candidate.store,
        });
    }
}
