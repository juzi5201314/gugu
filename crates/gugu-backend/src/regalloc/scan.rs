//! 带活跃空洞的确定性加权扫描；物理寄存器只由相交的段互斥。

use super::{
    Class, Error, Hint, LiveInfo, Location, PhysReg, Placement, RegSet, RegisterFile, Value,
    ValueAllocation,
};

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Statistics {
    pub peaks: Vec<(Class, u32)>,
    pub call_sites: u32,
    pub safepoint_spills: u32,
    pub allocated_values: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Scanned {
    pub values: Vec<ValueAllocation>,
    pub stats: Statistics,
}

pub fn scan(live: &LiveInfo, regs: &impl RegisterFile) -> Result<Scanned, Error> {
    if live
        .points
        .windows(2)
        .any(|p| p[0].use_slot > p[1].use_slot || p[0].def_slot > p[1].def_slot)
    {
        return Err(Error::new("allocation points are not ordered"));
    }
    let mut values = live
        .values
        .iter()
        .enumerate()
        .map(|(index, value)| {
            Ok(ValueAllocation {
                value: u32::try_from(index)
                    .map_err(|_| Error::new("too many allocation values"))?,
                class: value.class,
                root: value.root,
                range: value.range,
                segments: value.segments.clone(),
                registers: vec![],
                placement: if value.range.0 <= value.range.1 {
                    Placement::Location(Location::Slot(u32::MAX))
                } else {
                    Placement::Dead
                },
            })
        })
        .collect::<Result<Vec<_>, Error>>()?;
    for value in &live.values {
        // 活跃段按起点严格排序且不重叠，首尾必须与摘要区间一致。
        debug_assert!(value.segments.iter().all(|&(start, end)| start <= end));
        debug_assert!(value.segments.windows(2).all(|pair| pair[0].1 < pair[1].0));
        debug_assert!(
            value.range.0 > value.range.1
                || (value
                    .segments
                    .first()
                    .is_some_and(|segment| segment.0 == value.range.0)
                    && value
                        .segments
                        .last()
                        .is_some_and(|segment| segment.1 == value.range.1))
        );
        for crosses in [false, true] {
            for reg in regs.pool(value.class, crosses) {
                RegSet::single(*reg)?;
                if regs.class(*reg) != value.class {
                    return Err(Error::new("register pool has the wrong class"));
                }
            }
        }
    }
    let mut order = (0..values.len())
        .filter(|i| values[*i].range.0 <= values[*i].range.1)
        .collect::<Vec<_>>();
    order.sort_by_key(|i| (values[*i].range.0, values[*i].value));
    let blocked = blocked_masks(live);
    // PhysReg 是已校验的 0..64 编号；每个寄存器保存尚有未来活跃段的值。
    let mut owners: [Vec<usize>; 64] = std::array::from_fn(|_| Vec::new());
    let mut stats = Statistics::default();
    for index in order {
        let value = &live.values[index];
        let (start, end) = value.range;
        for owner in &mut owners {
            owner.retain(|other| values[*other].range.1 >= start);
        }
        let first = live.points.partition_point(|p| p.def_slot < start);
        let cross_call = live.points[first..]
            .iter()
            .take_while(|p| p.use_slot <= end)
            .any(|p| p.call && super::covers(&value.segments, p.use_slot, p.def_slot));
        let (mask, forced) = blocked[index];
        let mut assigned = None;
        if !forced {
            let conflicts =
                |other: &usize| super::overlaps(&value.segments, &values[*other].segments);
            let occupied = RegSet(owners.iter().enumerate().fold(0, |mask, (reg, owners)| {
                mask | if owners.iter().any(conflicts) {
                    1_u64 << reg
                } else {
                    0
                }
            }));
            assigned = pick(value, mask.union(occupied), cross_call, &values, regs);
            if assigned.is_none() {
                assigned = victim_register(index, live, &owners, mask, cross_call, regs);
                if let Some(reg) = assigned {
                    owners[usize::from(reg.0)].retain(|other| {
                        if !super::overlaps(&value.segments, &values[*other].segments) {
                            return true;
                        }
                        values[*other].placement = if live.values[*other].rematerializable {
                            Placement::Rematerialize
                        } else {
                            Placement::Location(Location::Slot(u32::MAX))
                        };
                        false
                    });
                }
            }
        }
        values[index].placement = match assigned {
            Some(reg) => {
                owners[usize::from(reg.0)].push(index);
                Placement::Location(Location::Reg(reg))
            }
            None if value.rematerializable => Placement::Rematerialize,
            None => {
                if forced {
                    stats.safepoint_spills = stats.safepoint_spills.saturating_add(1);
                }
                Placement::Location(Location::Slot(u32::MAX))
            }
        };
        stats.allocated_values = stats.allocated_values.saturating_add(1);
        let occupied = owners
            .iter()
            .enumerate()
            .filter(|(id, owners)| {
                regs.class(PhysReg(*id as u8)) == value.class
                    && owners
                        .iter()
                        .any(|other| values[*other].covers(start, start))
            })
            .count() as u32;
        match stats
            .peaks
            .iter_mut()
            .find(|(class, _)| *class == value.class)
        {
            Some((_, peak)) => *peak = (*peak).max(occupied),
            None => stats.peaks.push((value.class, occupied)),
        }
    }
    stats.call_sites = u32::try_from(live.points.iter().filter(|p| p.call).count())
        .map_err(|_| Error::new("too many allocation points"))?;
    Ok(Scanned { values, stats })
}

fn blocked_masks(live: &LiveInfo) -> Vec<(RegSet, bool)> {
    live.values
        .iter()
        .map(|value| {
            let mut mask = RegSet::default();
            let mut forced = value.forced;
            if value.range.0 <= value.range.1 {
                let first = live.points.partition_point(|p| p.def_slot < value.range.0);
                for point in live.points[first..]
                    .iter()
                    .take_while(|p| p.use_slot <= value.range.1)
                {
                    if !super::covers(&value.segments, point.use_slot, point.def_slot) {
                        continue;
                    }
                    mask = mask.union(point.mask);
                    forced |= point.pointer_spill && value.root.must_spill();
                }
            }
            (mask, forced)
        })
        .collect()
}

fn pick(
    value: &Value,
    mask: RegSet,
    cross_call: bool,
    values: &[ValueAllocation],
    regs: &impl RegisterFile,
) -> Option<PhysReg> {
    let free = |location: Location| match location {
        Location::Reg(reg) => reg.0 < 64 && !mask.contains(reg),
        Location::Slot(_) => false,
    };
    let hint = value.hints.iter().find_map(|hint| {
        let location = match hint {
            Hint::Register(reg) => Some(Location::Reg(*reg)),
            Hint::SameAs(source) => values
                .get(*source as usize)
                .and_then(ValueAllocation::location),
        }?;
        free(location).then_some(location)
    });
    let available = |reg: PhysReg| value.allowed.contains(reg) && free(Location::Reg(reg));
    if let Some(Location::Reg(reg)) = hint
        && regs.class(reg) == value.class
        && available(reg)
    {
        return Some(reg);
    }
    regs.pool(value.class, cross_call)
        .iter()
        .copied()
        .find(|reg| available(*reg))
}

fn victim_register(
    index: usize,
    live: &LiveInfo,
    owners: &[Vec<usize>; 64],
    mask: RegSet,
    cross_call: bool,
    regs: &impl RegisterFile,
) -> Option<PhysReg> {
    let value = &live.values[index];
    let cost = |value: &Value| -> u128 {
        if value.rematerializable {
            return 0;
        }
        let length: u64 = value
            .segments
            .iter()
            .map(|(start, end)| u64::from(end - start) + 1)
            .sum();
        u128::from(value.weight) * 1_000_000 / u128::from(length.max(1))
    };
    let mut best = cost(value);
    let mut chosen = None;
    let mut farthest = 0;
    // 只评估真正能释放当前合法寄存器的整组冲突值，绝不驱逐其它 class 或被 mask 禁用的值。
    for &reg in regs.pool(value.class, cross_call) {
        if !value.allowed.contains(reg) || mask.contains(reg) {
            continue;
        }
        let mut total = 0_u128;
        let mut next_use = u32::MAX;
        for &other in &owners[usize::from(reg.0)] {
            let candidate = &live.values[other];
            if !super::overlaps(&value.segments, &candidate.segments) {
                continue;
            }
            total = total.saturating_add(cost(candidate));
            let next = candidate.uses.partition_point(|slot| *slot < value.range.0);
            next_use = next_use.min(candidate.uses.get(next).copied().unwrap_or(u32::MAX));
        }
        if total < best || (chosen.is_some() && total == best && next_use > farthest) {
            best = total;
            farthest = next_use;
            chosen = Some(reg);
        }
    }
    chosen
}
