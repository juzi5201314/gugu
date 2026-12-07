use super::{
    BLOCK_BYTES, BLOCK_RECORDS, FUNCTION_BYTES, HEADER_BYTES, MAGIC, RawModelError, SourceTable,
    codec::word, invalid,
};

impl<'a> SourceTable<'a> {
    pub(super) fn header(bytes: &'a [u8]) -> Result<Self, RawModelError> {
        if bytes.len() < HEADER_BYTES
            || bytes.len() > u32::MAX as usize
            || &bytes[..8] != MAGIC
            || word(bytes, 8) != 2
        {
            return Err(invalid("源码表头或版本不合法"));
        }
        let records = word(bytes, 12);
        let functions = word(bytes, 16);
        let blocks = word(bytes, 20);
        let paths = word(bytes, 24);
        if functions > records || blocks > records || paths > records {
            return Err(invalid("源码目录计数超出记录数"));
        }
        let block_offset = advance(
            HEADER_BYTES,
            u64::from(functions) * FUNCTION_BYTES as u64,
            bytes.len(),
        )?;
        let path_offset = advance(
            block_offset,
            u64::from(blocks) * BLOCK_BYTES as u64,
            bytes.len(),
        )?;
        let string_offset = advance(path_offset, (u64::from(paths) + 1) * 4, bytes.len())?;
        let data_offset = advance(string_offset, u64::from(word(bytes, 28)), bytes.len())?;
        Ok(Self {
            bytes,
            records,
            functions,
            blocks,
            paths,
            block_offset,
            path_offset,
            string_offset,
            data_offset,
        })
    }

    pub(super) fn validate(
        &self,
        expected: Option<&[super::SourceRecord<'_>]>,
    ) -> Result<(), RawModelError> {
        self.validate_paths()?;
        let data_len = self.bytes.len() - self.data_offset;
        if self.blocks == 0 {
            if self.records != 0 || self.functions != 0 || self.paths != 0 || data_len != 0 {
                return Err(invalid("空源码表含多余目录或数据"));
            }
            if expected.is_some_and(|records| !records.is_empty()) {
                return Err(invalid("紧凑源码记录往返不一致"));
            }
            return Ok(());
        }
        let mut last_offset = None;
        for i in 0..self.blocks {
            let offset = self.block(i).offset;
            if offset >= data_len
                || (i == 0 && offset != 0)
                || last_offset.is_some_and(|previous| offset <= previous)
            {
                return Err(invalid("源码块偏移未紧密覆盖数据"));
            }
            last_offset = Some(offset);
        }
        self.validate_functions(expected)
    }

    fn validate_paths(&self) -> Result<(), RawModelError> {
        let string_bytes = self.data_offset - self.string_offset;
        let mut previous = 0;
        for i in 0..=self.paths {
            let offset = word(self.bytes, self.path_offset + i as usize * 4) as usize;
            if offset > string_bytes || (i == 0 && offset != 0) || (i > 0 && offset <= previous) {
                return Err(invalid("源码路径偏移不合法"));
            }
            previous = offset;
        }
        if previous != string_bytes {
            return Err(invalid("源码路径池长度不一致"));
        }
        let mut last = None;
        for i in 0..self.paths {
            let path = self.path(i)?;
            if last.is_some_and(|previous| previous >= path) {
                return Err(invalid("源码路径未去重排序"));
            }
            last = Some(path);
        }
        Ok(())
    }

    fn validate_functions(
        &self,
        expected: Option<&[super::SourceRecord<'_>]>,
    ) -> Result<(), RawModelError> {
        let (mut record_cursor, mut block_cursor) = (0_u32, 0_u32);
        let mut last_function = None;
        let mut expected_cursor = 0usize;
        let mut roundtrip_mismatch = false;
        for index in 0..self.functions {
            let function = self.function(index);
            if function.count == 0
                || function.first_record != record_cursor
                || function.first_block != block_cursor
                || last_function.is_some_and(|id| id >= function.id)
            {
                return Err(invalid("源码函数目录不连续或未排序"));
            }
            record_cursor = record_cursor
                .checked_add(function.count)
                .filter(|n| *n <= self.records)
                .ok_or_else(|| invalid("源码记录数越界"))?;
            let block_end = block_cursor
                .checked_add(function.count.div_ceil(BLOCK_RECORDS))
                .filter(|n| *n <= self.blocks)
                .ok_or_else(|| invalid("源码块数量越界"))?;
            self.validate_function(
                function,
                block_end,
                expected,
                &mut expected_cursor,
                &mut roundtrip_mismatch,
            )?;
            block_cursor = block_end;
            last_function = Some(function.id);
        }
        if record_cursor != self.records || block_cursor != self.blocks {
            return Err(invalid("源码函数目录未覆盖全部记录"));
        }
        if let Some(expected) = expected
            && (roundtrip_mismatch || expected_cursor != expected.len())
        {
            return Err(invalid("紧凑源码记录往返不一致"));
        }
        Ok(())
    }

    fn validate_function(
        &self,
        function: super::Function,
        end: u32,
        expected: Option<&[super::SourceRecord<'_>]>,
        expected_cursor: &mut usize,
        roundtrip_mismatch: &mut bool,
    ) -> Result<(), RawModelError> {
        let mut previous = None;
        let mut prefix_end = 0;
        for index in function.first_block..end {
            let block = self.block(index);
            let mut decoder = self.decoder(function, index);
            let mut max_end = 0;
            let mut first = true;
            while let Some(record) = decoder.next(self)? {
                if (first && record.pc_start != block.first_pc)
                    || previous.is_some_and(|order| order > record.order())
                {
                    return Err(invalid("源码记录顺序或块起点不一致"));
                }
                if let Some(expected) = expected {
                    if expected.get(*expected_cursor) != Some(&record) {
                        *roundtrip_mismatch = true;
                    }
                    *expected_cursor += 1;
                }
                previous = Some(record.order());
                first = false;
                max_end = max_end.max(record.pc_end);
            }
            prefix_end = prefix_end.max(max_end);
            if decoder.position != self.block_data(index).len()
                || max_end != block.max_end
                || prefix_end != block.prefix_end
            {
                return Err(invalid("源码块数据长度或 PC 索引不一致"));
            }
        }
        Ok(())
    }
}

fn advance(start: usize, bytes: u64, length: usize) -> Result<usize, RawModelError> {
    let end = (start as u64)
        .checked_add(bytes)
        .filter(|end| *end <= length as u64)
        .ok_or_else(|| invalid("源码目录越界"))?;
    Ok(end as usize)
}
