use std::collections::{HashMap, HashSet};

use super::codec::zigzag;
use super::{
    BLOCK_BYTES, BLOCK_RECORDS, FUNCTION_BYTES, HEADER_BYTES, MAGIC, RawModelError, SourceRecord,
    SourceTable, invalid,
};
use crate::gc_metadata_schema::encode_uleb;

/// 按规范顺序编码，保留原始编号；写出前通过同一读取器验证并逐记录比较。
pub fn encode(records: &[SourceRecord<'_>]) -> Result<Vec<u8>, RawModelError> {
    validate_input(records)?;
    // 同一函数内连续记录几乎总是同一源码路径：先做相邻去重，再把 ~O(文件数) 个唯一路径排序建表，
    // 避免把全部数万条记录逐条插入 BTreeMap。
    let mut seen: HashSet<&str> = HashSet::new();
    let mut last_path = "";
    for record in records {
        if record.path != last_path {
            last_path = record.path;
            seen.insert(last_path);
        }
    }
    let mut sorted_paths: Vec<&str> = seen.into_iter().collect();
    sorted_paths.sort_unstable();
    let mut files: HashMap<&str, u32> = HashMap::with_capacity(sorted_paths.len());
    for (index, &path) in sorted_paths.iter().enumerate() {
        files.insert(path, index as u32);
    }
    let mut encoder = Encoder::with_estimate(records.len());
    let mut cursor = 0;
    while cursor < records.len() {
        let count = records[cursor..].partition_point(|r| r.function == records[cursor].function);
        encoder.function(&records[cursor..cursor + count], cursor, &files)?;
        cursor += count;
    }
    let output = encoder.finish(records.len(), &sorted_paths)?;
    SourceTable::decode_and_verify_records(&output, records)?;
    Ok(output)
}

fn validate_input(records: &[SourceRecord<'_>]) -> Result<(), RawModelError> {
    narrow(records.len())?;
    for record in records {
        if record.pc_start >= record.pc_end
            || record.line == 0
            || record.column == 0
            || record.flags & !3 != 0
            || record.path.is_empty()
        {
            return Err(invalid("源码记录范围、行列、路径或标志不合法"));
        }
    }
    if records
        .windows(2)
        .any(|pair| pair[0].order() > pair[1].order())
    {
        return Err(invalid("源码记录没有按函数、PC 和路径排序"));
    }
    Ok(())
}

#[derive(Default)]
struct Encoder {
    functions: Vec<u8>,
    blocks: Vec<u8>,
    data: Vec<u8>,
}

impl Encoder {
    fn with_estimate(record_count: usize) -> Self {
        let est_blocks = record_count.div_ceil(BLOCK_RECORDS as usize);
        Self {
            functions: Vec::with_capacity((est_blocks / 2).max(1) * FUNCTION_BYTES),
            blocks: Vec::with_capacity(est_blocks * BLOCK_BYTES),
            data: Vec::with_capacity(record_count * 3),
        }
    }

    fn function(
        &mut self,
        records: &[SourceRecord<'_>],
        first: usize,
        files: &HashMap<&str, u32>,
    ) -> Result<(), RawModelError> {
        words(
            &mut self.functions,
            &[
                records[0].function,
                narrow(first)?,
                narrow(records.len())?,
                narrow(self.blocks.len() / BLOCK_BYTES)?,
            ],
        );
        let mut prefix_end = 0;
        for chunk in records.chunks(BLOCK_RECORDS as usize) {
            debug_assert!(chunk.len() <= BLOCK_RECORDS as usize);
            let max_end = chunk.iter().map(|r| r.pc_end).max().expect("源码块非空");
            prefix_end = prefix_end.max(max_end);
            words(
                &mut self.blocks,
                &[
                    chunk[0].pc_start,
                    max_end,
                    prefix_end,
                    narrow(self.data.len())?,
                ],
            );
            encode_block(&mut self.data, chunk, files);
        }
        Ok(())
    }

    fn finish(self, count: usize, sorted_paths: &[&str]) -> Result<Vec<u8>, RawModelError> {
        let string_bytes = sorted_paths.iter().try_fold(0_usize, |total, path| {
            total
                .checked_add(path.len())
                .ok_or_else(|| invalid("源码路径池溢出"))
        })?;
        let path_bytes = sorted_paths
            .len()
            .checked_add(1)
            .and_then(|n| n.checked_mul(4))
            .ok_or_else(|| invalid("源码目录溢出"))?;
        let size = [
            self.functions.len(),
            self.blocks.len(),
            path_bytes,
            string_bytes,
            self.data.len(),
        ]
        .into_iter()
        .try_fold(HEADER_BYTES, |total, bytes| {
            total
                .checked_add(bytes)
                .ok_or_else(|| invalid("源码表长度溢出"))
        })?;
        narrow(size)?;
        let mut output = Vec::with_capacity(size);
        output.extend_from_slice(MAGIC);
        words(
            &mut output,
            &[
                2,
                narrow(count)?,
                narrow(self.functions.len() / FUNCTION_BYTES)?,
                narrow(self.blocks.len() / BLOCK_BYTES)?,
                narrow(sorted_paths.len())?,
                narrow(string_bytes)?,
            ],
        );
        output.extend_from_slice(&self.functions);
        output.extend_from_slice(&self.blocks);
        let mut offset = 0;
        for path in sorted_paths {
            words(&mut output, &[offset]);
            offset += path.len() as u32;
        }
        words(&mut output, &[offset]);
        for path in sorted_paths {
            output.extend_from_slice(path.as_bytes());
        }
        output.extend_from_slice(&self.data);
        Ok(output)
    }
}

fn encode_block(out: &mut Vec<u8>, records: &[SourceRecord<'_>], files: &HashMap<&str, u32>) {
    let (mut file, mut line, mut column) = (0, 0, 0);
    let mut cached_path: Option<&str> = None;
    let mut pc = records[0].pc_start;
    let mut cursor = 0;
    while cursor < records.len() {
        let record = records[cursor];
        let count = records[cursor..]
            .iter()
            .take_while(|r| {
                (r.path, r.line, r.column, r.flags)
                    == (record.path, record.line, record.column, record.flags)
            })
            .count();
        let next_file = if cached_path == Some(record.path) {
            file
        } else {
            cached_path = Some(record.path);
            files[record.path]
        };
        let tag = u64::from(record.flags)
            | (u64::from(next_file != file) << 2)
            | (u64::from(record.line != line) << 3)
            | (u64::from(record.column != column) << 4)
            | (((count - 1) as u64) << 5);
        encode_uleb(out, tag);
        if next_file != file {
            encode_uleb(out, u64::from(next_file));
        }
        if record.line != line {
            encode_uleb(out, zigzag(i64::from(record.line) - i64::from(line)));
        }
        if record.column != column {
            encode_uleb(out, u64::from(record.column));
        }
        (file, line, column) = (next_file, record.line, record.column);
        for record in &records[cursor..cursor + count] {
            let gap = i64::from(record.pc_start) - i64::from(pc);
            encode_uleb(
                out,
                (u64::from(record.pc_end - record.pc_start - 1) << 1) | u64::from(gap != 0),
            );
            if gap != 0 {
                encode_uleb(out, zigzag(gap));
            }
            pc = record.pc_end;
        }
        cursor += count;
    }
}

fn words(out: &mut Vec<u8>, values: &[u32]) {
    for value in values {
        out.extend_from_slice(&value.to_le_bytes());
    }
}

fn narrow(value: usize) -> Result<u32, RawModelError> {
    u32::try_from(value).map_err(|_| invalid("源码表超过 u32 格式上限"))
}
