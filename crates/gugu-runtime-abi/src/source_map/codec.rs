use super::{BLOCK_RECORDS, RawModelError, SourceRecord, SourceTable, invalid};
use crate::gc_metadata_schema::decode_uleb;

pub(super) fn word(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().expect("已验证定宽目录"))
}

pub(super) fn zigzag(value: i64) -> u64 {
    ((value << 1) ^ (value >> 63)) as u64
}

fn add_delta(base: u32, value: u64) -> Result<u32, RawModelError> {
    // 两个 u32 的差经 ZigZag 至多占 33 bit，先校验再做有符号加法。
    if value > u64::from(u32::MAX) * 2 {
        return Err(invalid("源码位置差分溢出"));
    }
    let delta = (value >> 1) as i64 ^ -((value & 1) as i64);
    u32::try_from(i64::from(base) + delta).map_err(|_| invalid("源码位置差分越界"))
}

pub(super) struct BlockDecoder<'a> {
    bytes: &'a [u8],
    pub(super) position: usize,
    remaining: u32,
    run: u32,
    function: u32,
    pc: u32,
    file: u32,
    path: &'a str,
    line: u32,
    column: u32,
    flags: u32,
}

impl<'a> BlockDecoder<'a> {
    pub(super) fn new(bytes: &'a [u8], function: u32, pc: u32, count: u32) -> Self {
        debug_assert!((1..=BLOCK_RECORDS).contains(&count), "源码块的固定记录上界");
        Self {
            bytes,
            position: 0,
            remaining: count,
            run: 0,
            function,
            pc,
            file: 0,
            path: "",
            line: 0,
            column: 0,
            flags: 0,
        }
    }

    pub(super) fn next(
        &mut self,
        table: &SourceTable<'a>,
    ) -> Result<Option<SourceRecord<'a>>, RawModelError> {
        if self.remaining == 0 {
            return Ok(None);
        }
        if self.run == 0 {
            self.read_location(table)?;
        }
        let span = self.varint()?;
        let length = u32::try_from((span >> 1) + 1).map_err(|_| invalid("源码 PC 长度溢出"))?;
        let start = if span & 1 != 0 {
            add_delta(self.pc, self.varint()?)?
        } else {
            self.pc
        };
        self.pc = start
            .checked_add(length)
            .ok_or_else(|| invalid("源码 PC 范围溢出"))?;
        self.run -= 1;
        self.remaining -= 1;
        Ok(Some(SourceRecord {
            function: self.function,
            pc_start: start,
            pc_end: self.pc,
            path: self.path,
            line: self.line,
            column: self.column,
            flags: self.flags,
        }))
    }

    fn read_location(&mut self, table: &SourceTable<'a>) -> Result<(), RawModelError> {
        let tag = self.varint()?;
        self.run = u32::try_from((tag >> 5) + 1).map_err(|_| invalid("源码重复记录数溢出"))?;
        if self.run > self.remaining {
            return Err(invalid("源码重复记录跨越块界"));
        }
        self.flags = (tag & 3) as u32;
        if tag & 4 != 0 {
            self.file = self.u32()?;
        }
        if self.path.is_empty() || tag & 4 != 0 {
            self.path = table.path(self.file)?;
        }
        if tag & 8 != 0 {
            self.line = add_delta(self.line, self.varint()?)?;
        }
        if tag & 16 != 0 {
            self.column = self.u32()?;
        }
        if self.line == 0 || self.column == 0 {
            return Err(invalid("源码行列必须从 1 开始"));
        }
        Ok(())
    }

    fn varint(&mut self) -> Result<u64, RawModelError> {
        decode_uleb(self.bytes, &mut self.position)
    }

    fn u32(&mut self) -> Result<u32, RawModelError> {
        u32::try_from(self.varint()?).map_err(|_| invalid("源码字段超出 u32"))
    }
}
