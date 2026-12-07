//! 可直接借用镜像字节的源码位置表；记录身份与重叠区间语义不受压缩影响。

mod codec;
mod encode;
mod validate;

#[cfg(test)]
mod tests;

use crate::model::RawModelError;
use codec::{BlockDecoder, word};
pub use encode::encode;

pub const MAGIC: &[u8; 8] = b"GUGUSRC2";
const HEADER_BYTES: usize = 32;
const FUNCTION_BYTES: usize = 16;
const BLOCK_BYTES: usize = 16;
// 每块独立重启，最多解码 32 条记录；精确记录查询不随函数长度增长。
pub const BLOCK_RECORDS: u32 = 32;

/// 逻辑记录；path 借用源码表或镜像字符串池，不逐记录分配。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SourceRecord<'a> {
    pub function: u32,
    pub pc_start: u32,
    pub pc_end: u32,
    pub path: &'a str,
    pub line: u32,
    pub column: u32,
    pub flags: u32,
}

impl<'a> SourceRecord<'a> {
    fn order(&self) -> (u32, u32, u32, &'a str) {
        (self.function, self.pc_start, self.pc_end, self.path)
    }
}

/// 完整校验后的只读表。构造与查询均不分配，查询不解压整张表。
#[derive(Clone, Copy, Debug)]
pub struct SourceTable<'a> {
    bytes: &'a [u8],
    records: u32,
    functions: u32,
    blocks: u32,
    paths: u32,
    block_offset: usize,
    path_offset: usize,
    string_offset: usize,
    data_offset: usize,
}

impl<'a> SourceTable<'a> {
    pub fn decode(bytes: &'a [u8]) -> Result<Self, RawModelError> {
        let table = Self::header(bytes)?;
        table.validate(None)?;
        Ok(table)
    }

    /// 供编码器单遍校验结构并同步逐记录比对往返一致性，避免对同一编码块解码两次。
    pub(super) fn decode_and_verify_records(
        bytes: &'a [u8],
        expected: &[SourceRecord<'_>],
    ) -> Result<Self, RawModelError> {
        let table = Self::header(bytes)?;
        table.validate(Some(expected))?;
        Ok(table)
    }

    pub fn record_count(&self) -> u32 {
        self.records
    }

    pub fn function_count(&self) -> u32 {
        self.functions
    }

    pub fn records(&self) -> Records<'a> {
        Records {
            table: *self,
            function: 0,
            block: 0,
            decoder: None,
        }
    }

    /// 按稳定逻辑编号访问；二分函数目录后只解码一块。
    pub fn record(&self, index: u32) -> Option<SourceRecord<'a>> {
        if index >= self.records {
            return None;
        }
        let function_index =
            upper_bound(self.functions, |i| self.function(i).first_record <= index) - 1;
        let function = self.function(function_index);
        let relative = index - function.first_record;
        let block_index = function.first_block + relative / BLOCK_RECORDS;
        self.block_records(function, block_index)
            .nth((relative % BLOCK_RECORDS) as usize)
    }

    /// 返回覆盖 PC 的最短原始区间；同长时按原记录编号选择。
    pub fn lookup(&self, function_id: u32, pc: u32) -> Option<(u32, SourceRecord<'a>)> {
        let index =
            upper_bound(self.functions, |i| self.function(i).id <= function_id).checked_sub(1)?;
        let function = self.function(index);
        if function.id != function_id {
            return None;
        }
        let count = function.count.div_ceil(BLOCK_RECORDS);
        let mut end = upper_bound(count, |i| {
            self.block(function.first_block + i).first_pc <= pc
        });
        let mut best: Option<(u32, SourceRecord<'a>)> = None;
        while end > 0 {
            end -= 1;
            let block_index = function.first_block + end;
            let block = self.block(block_index);
            if block.prefix_end <= pc {
                break;
            }
            if block.max_end <= pc {
                continue;
            }
            for (local, record) in self.block_records(function, block_index).enumerate() {
                if record.pc_start > pc {
                    break;
                }
                let ordinal = function.first_record + end * BLOCK_RECORDS + local as u32;
                if pc < record.pc_end
                    && best.is_none_or(|(previous, found)| {
                        (record.pc_end - record.pc_start, ordinal)
                            < (found.pc_end - found.pc_start, previous)
                    })
                {
                    best = Some((ordinal, record));
                }
            }
        }
        best
    }

    fn function(&self, index: u32) -> Function {
        let at = HEADER_BYTES + index as usize * FUNCTION_BYTES;
        Function {
            id: word(self.bytes, at),
            first_record: word(self.bytes, at + 4),
            count: word(self.bytes, at + 8),
            first_block: word(self.bytes, at + 12),
        }
    }

    fn block(&self, index: u32) -> Block {
        let at = self.block_offset + index as usize * BLOCK_BYTES;
        Block {
            first_pc: word(self.bytes, at),
            max_end: word(self.bytes, at + 4),
            prefix_end: word(self.bytes, at + 8),
            offset: word(self.bytes, at + 12) as usize,
        }
    }

    fn block_data(&self, index: u32) -> &'a [u8] {
        let end = if index + 1 == self.blocks {
            self.bytes.len() - self.data_offset
        } else {
            self.block(index + 1).offset
        };
        &self.bytes[self.data_offset + self.block(index).offset..self.data_offset + end]
    }

    fn path(&self, index: u32) -> Result<&'a str, RawModelError> {
        if index >= self.paths {
            return Err(invalid("源码文件编号越界"));
        }
        let at = self.path_offset + index as usize * 4;
        let start = self.string_offset + word(self.bytes, at) as usize;
        let end = self.string_offset + word(self.bytes, at + 4) as usize;
        std::str::from_utf8(&self.bytes[start..end]).map_err(|_| invalid("源码路径不是 UTF-8"))
    }

    fn decoder(&self, function: Function, block: u32) -> BlockDecoder<'a> {
        let remaining = function.count - (block - function.first_block) * BLOCK_RECORDS;
        BlockDecoder::new(
            self.block_data(block),
            function.id,
            self.block(block).first_pc,
            remaining.min(BLOCK_RECORDS),
        )
    }

    fn block_records(
        &self,
        function: Function,
        block: u32,
    ) -> impl Iterator<Item = SourceRecord<'a>> + '_ {
        let mut decoder = self.decoder(function, block);
        std::iter::from_fn(move || decoder.next(self).expect("源码表已完整校验"))
    }
}

#[derive(Clone, Copy)]
struct Function {
    id: u32,
    first_record: u32,
    count: u32,
    first_block: u32,
}

#[derive(Clone, Copy)]
struct Block {
    first_pc: u32,
    max_end: u32,
    prefix_end: u32,
    offset: usize,
}

pub struct Records<'a> {
    table: SourceTable<'a>,
    function: u32,
    block: u32,
    decoder: Option<BlockDecoder<'a>>,
}

impl<'a> Iterator for Records<'a> {
    type Item = SourceRecord<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if self.block == self.table.blocks {
                return None;
            }
            if let Some(decoder) = &mut self.decoder {
                if let Some(record) = decoder.next(&self.table).expect("源码表已完整校验") {
                    return Some(record);
                }
                self.block += 1;
            }
            if self.block == self.table.blocks {
                return None;
            }
            while self.function + 1 < self.table.functions
                && self.table.function(self.function + 1).first_block <= self.block
            {
                self.function += 1;
            }
            self.decoder = Some(
                self.table
                    .decoder(self.table.function(self.function), self.block),
            );
        }
    }
}

fn upper_bound(count: u32, mut before: impl FnMut(u32) -> bool) -> u32 {
    let (mut left, mut right) = (0, count);
    while left < right {
        let middle = left + (right - left) / 2;
        if before(middle) {
            left = middle + 1;
        } else {
            right = middle;
        }
    }
    left
}

fn invalid(message: &str) -> RawModelError {
    RawModelError::new(message)
}
