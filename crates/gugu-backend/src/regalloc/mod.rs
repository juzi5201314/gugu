//! Architecture-neutral allocation over normalized machine events.

pub mod live;
pub mod parallel;
pub mod promote;
pub mod scan;
pub mod slots;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Class(pub u8);

/// Architecture-local identity, independent of serialized register codes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PhysReg(pub u8);

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RegSet(pub u64);

impl RegSet {
    pub fn single(reg: PhysReg) -> Result<Self, Error> {
        1_u64
            .checked_shl(u32::from(reg.0))
            .map(Self)
            .ok_or_else(|| Error::new("register identity exceeds mask capacity"))
    }

    pub fn contains(self, reg: PhysReg) -> bool {
        Self::single(reg).is_ok_and(|bit| self.0 & bit.0 != 0)
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum RootClass {
    NonPointer = 0,
    HeapPointer = 1,
    StackPointer = 2,
}

impl RootClass {
    pub const fn code(self) -> u8 {
        self as u8
    }
    pub const fn must_spill(self) -> bool {
        !matches!(self, Self::NonPointer)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Location {
    Reg(PhysReg),
    Slot(u32),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Placement {
    Location(Location),
    Rematerialize,
    Dead,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Hint {
    Register(PhysReg),
    SameAs(u32),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Value {
    pub class: Class,
    pub root: RootClass,
    pub allowed: RegSet,
    pub rematerializable: bool,
    pub range: (u32, u32),
    pub segments: Vec<(u32, u32)>,
    pub uses: Vec<u32>,
    pub forced: bool,
    pub weight: u64,
    pub hints: Vec<Hint>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Point {
    pub use_slot: u32,
    pub def_slot: u32,
    pub mask: RegSet,
    pub pointer_spill: bool,
    pub call: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LiveInfo {
    pub values: Vec<Value>,
    pub points: Vec<Point>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ValueAllocation {
    pub value: u32,
    pub class: Class,
    pub root: RootClass,
    pub range: (u32, u32),
    pub segments: Vec<(u32, u32)>,
    pub placement: Placement,
    /// 直线区域内的寄存器段；区域边界与安全点始终使用稳定 home。
    pub registers: Vec<RegisterSegment>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RegisterSegment {
    pub start: u32,
    pub end: u32,
    pub reg: PhysReg,
    pub load: bool,
    pub store: bool,
}

impl ValueAllocation {
    pub fn covers(&self, start: u32, end: u32) -> bool {
        covers(&self.segments, start, end)
    }

    pub fn location_at(&self, slot: u32) -> Option<Location> {
        let index = self.registers.partition_point(|segment| segment.end < slot);
        if let Some(segment) = self
            .registers
            .get(index)
            .filter(|segment| segment.start <= slot)
        {
            return Some(Location::Reg(segment.reg));
        }
        self.location()
    }
    pub const fn location(&self) -> Option<Location> {
        match self.placement {
            Placement::Location(location) => Some(location),
            Placement::Rematerialize | Placement::Dead => None,
        }
    }
}

/// 区间严格按起点排序且不相交，点查只需一次二分。
pub fn covers(segments: &[(u32, u32)], start: u32, end: u32) -> bool {
    let index = segments.partition_point(|range| range.1 < start);
    segments.get(index).is_some_and(|range| range.0 <= end)
}

pub fn overlaps(left: &[(u32, u32)], right: &[(u32, u32)]) -> bool {
    let (mut a, mut b) = (0, 0);
    while a < left.len() && b < right.len() {
        if left[a].1 < right[b].0 {
            a += 1;
        } else if right[b].1 < left[a].0 {
            b += 1;
        } else {
            return true;
        }
    }
    false
}

/// 将稳定 home 与局部寄存器段展开成按 slot 排序、互不相交的位置表。
pub fn located_segments(
    segments: &[(u32, u32)],
    registers: &[RegisterSegment],
    home: Location,
) -> Vec<(u32, u32, Location)> {
    let mut result = Vec::new();
    for &(start, end) in segments {
        let mut cursor = start;
        let first = registers.partition_point(|segment| segment.end < start);
        for register in registers[first..]
            .iter()
            .take_while(|segment| segment.start <= end)
        {
            let left = register.start.max(start);
            let right = register.end.min(end);
            if cursor < left {
                result.push((cursor, left - 1, home));
            }
            result.push((left, right, Location::Reg(register.reg)));
            cursor = right + 1;
        }
        if cursor <= end {
            result.push((cursor, end, home));
        }
    }
    result
}

pub trait RegisterFile {
    fn class(&self, reg: PhysReg) -> Class;
    fn pool(&self, class: Class, crosses_call: bool) -> &[PhysReg];
    fn spill_layout(&self, class: Class) -> (u32, u32);
    fn copy_scratch(&self, class: Class) -> Option<PhysReg>;
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Error(String);

impl Error {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}
