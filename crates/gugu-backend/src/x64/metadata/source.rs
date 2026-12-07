use super::*;
use crate::runtime::source_map::{BLOCK_RECORDS, MAGIC};
use crate::source::SourceSnapshot;

const HEADER_BYTES: usize = 32;
const FUNCTION_BYTES: usize = 16;
const BLOCK_BYTES: usize = 16;
const SYNTHETIC_SOURCE: u32 = u32::MAX;

struct SourceLookupCache<'a> {
    last_source: Option<(u32, Option<&'a SourceSnapshot>)>,
    last_pos: Option<(u32, u32, u32, u32)>,
}

impl<'a> SourceLookupCache<'a> {
    fn new() -> Self {
        Self {
            last_source: None,
            last_pos: None,
        }
    }

    fn resolve(
        &mut self,
        sources: &'a SourceMap,
        source: u32,
        start: u32,
    ) -> (u32, Option<[u8; 32]>, u32, u32, bool) {
        let snapshot = match self.last_source {
            Some((id, cached)) if id == source => cached,
            _ => {
                let found = sources.snapshot(SourceFileId::new(source));
                self.last_source = Some((source, found));
                found
            }
        };
        let Some(snapshot) = snapshot else {
            return (SYNTHETIC_SOURCE, None, 1, 1, true);
        };
        let hash = Some(snapshot.content_hash());
        if let Some((last_src, last_start, line, col)) = self.last_pos
            && last_src == source
            && last_start == start
        {
            return (source, hash, line, col, false);
        }
        let (line, column) = snapshot
            .line_column(start as usize)
            .ok()
            .map(|position| (position.line, position.column))
            .unwrap_or((1, 1));
        self.last_pos = Some((source, start, line, column));
        (source, hash, line, column, false)
    }
}

/// 解析单个片段的源码数据及其依赖 `(SourceFileId, content_hash)`；合法的单源文件函数直接预编码为
/// `CachedSourceData::PreEncoded`，热编译时仅回填每块首条游程 `file_id` 并整段 `memcpy` 其余字节。
pub(super) fn extract_cached_source_data(
    body: &Body,
    fragment: &FragmentPayload,
    sources: &SourceMap,
) -> (CachedSourceData, Vec<SourceDep>) {
    let (sites, deps) = extract_source_sites(body, fragment, sources);
    let data = build_cached_source_data(sites);
    (data, deps)
}

fn build_cached_source_data(mut sites: Vec<CachedSourceSite>) -> CachedSourceData {
    if sites.is_empty() {
        return CachedSourceData::Empty;
    }
    let first_source = sites[0].source;
    let mut single_source = true;
    let mut ordered = true;
    let mut prev_key = (0_u32, 0_u32);
    for (idx, site) in sites.iter().enumerate() {
        if site.pc_start >= site.pc_end
            || site.line == 0
            || site.column == 0
            || site.flags & !3 != 0
        {
            return CachedSourceData::Sites(sites.into_boxed_slice());
        }
        if site.source != first_source {
            single_source = false;
            break;
        }
        let key = (site.pc_start, site.pc_end);
        if idx > 0 && prev_key > key {
            ordered = false;
        }
        prev_key = key;
    }
    if !single_source {
        return CachedSourceData::Sites(sites.into_boxed_slice());
    }
    if !ordered {
        // 单源文件下每条记录 `file_id` 相同，按 `(pc_start, pc_end)` 排序与 `(pc_start, pc_end, file_id)` 严格一致。
        sites.sort_by_key(|s| (s.pc_start, s.pc_end));
    }
    let Ok(record_count) = u32::try_from(sites.len()) else {
        return CachedSourceData::Sites(sites.into_boxed_slice());
    };
    let mut blocks = Vec::with_capacity(sites.len().div_ceil(BLOCK_RECORDS as usize));
    let mut rest_bytes = Vec::with_capacity(sites.len() * 3);
    let mut prefix_end = 0_u32;
    for chunk in sites.chunks(BLOCK_RECORDS as usize) {
        let max_end = chunk.iter().map(|s| s.pc_end).max().expect("源码块非空");
        prefix_end = prefix_end.max(max_end);
        let rest_start = u32::try_from(rest_bytes.len()).expect("预编码源码字节适配 u32");
        let first_tag_no_file = preencode_single_source_block(&mut rest_bytes, chunk);
        let rest_end = u32::try_from(rest_bytes.len()).expect("预编码源码字节适配 u32");
        blocks.push(PreEncodedSourceBlock {
            pc_start: chunk[0].pc_start,
            max_end,
            prefix_end,
            first_tag_no_file,
            rest_start,
            rest_end,
        });
    }
    CachedSourceData::PreEncoded {
        source: first_source,
        record_count,
        blocks: blocks.into_boxed_slice(),
        rest_bytes: rest_bytes.into_boxed_slice(),
    }
}

/// 预编码单个单源文件源码块：返回首游程不含 `file_id` 变更位（bit 2）的 tag，
/// 并把紧随首游程 `file_id` 之后的全部字节追加到 `out`。
fn preencode_single_source_block(out: &mut Vec<u8>, sites: &[CachedSourceSite]) -> u64 {
    let (mut line, mut column) = (0_u32, 0_u32);
    let mut pc = sites[0].pc_start;
    let mut cursor = 0_usize;
    let mut first_tag_no_file = 0_u64;
    while cursor < sites.len() {
        let head = sites[cursor];
        let mut count = 1_usize;
        while cursor + count < sites.len() {
            let next = sites[cursor + count];
            if next.line != head.line || next.column != head.column || next.flags != head.flags {
                break;
            }
            count += 1;
        }
        let tag_no_file = u64::from(head.flags)
            | (u64::from(head.line != line) << 3)
            | (u64::from(head.column != column) << 4)
            | (((count - 1) as u64) << 5);
        if cursor == 0 {
            first_tag_no_file = tag_no_file;
        } else {
            push_uleb(out, tag_no_file);
        }
        if head.line != line {
            push_uleb(out, zigzag(i64::from(head.line) - i64::from(line)));
        }
        if head.column != column {
            push_uleb(out, u64::from(head.column));
        }
        (line, column) = (head.line, head.column);
        for site in &sites[cursor..cursor + count] {
            let gap = i64::from(site.pc_start) - i64::from(pc);
            push_uleb(
                out,
                (u64::from(site.pc_end - site.pc_start - 1) << 1) | u64::from(gap != 0),
            );
            if gap != 0 {
                push_uleb(out, zigzag(gap));
            }
            pc = site.pc_end;
        }
        cursor += count;
    }
    first_tag_no_file
}

/// 解析单个片段的全部源码站点记录及其依赖的 `(SourceFileId, content_hash)`，供分区缓存复用。
pub(super) fn extract_source_sites(
    body: &Body,
    fragment: &FragmentPayload,
    sources: &SourceMap,
) -> (Vec<CachedSourceSite>, Vec<SourceDep>) {
    let mut sites = Vec::with_capacity(fragment.sites.len());
    let mut deps: Vec<SourceDep> = Vec::new();
    let mut cache = SourceLookupCache::new();
    for site in &fragment.sites {
        if site.bytes.1 <= site.bytes.0 {
            continue;
        }
        let Some(info) = source_info(body, site) else {
            continue;
        };
        let location = &info.location;
        let (resolved_source, dep_hash, line, column, missing_snapshot) =
            cache.resolve(sources, location.source, location.start);
        if !deps.iter().any(|(id, _)| *id == location.source) {
            deps.push((location.source, dep_hash));
        }
        let mut flags = 0_u8;
        if site.op == "Trap"
            || site.op == "ResumePanic"
            || fragment
                .site_cold_edges(site)
                .iter()
                .any(|edge| matches!(edge.kind, super::super::inst::ColdEdgeKind::Trap))
        {
            flags |= 1;
        }
        if location.expansion != 0 || missing_snapshot {
            flags |= 1 << 1;
        }
        sites.push(CachedSourceSite {
            pc_start: site.bytes.0,
            pc_end: site.bytes.1,
            source: resolved_source,
            line,
            column,
            flags,
        });
    }
    (sites, deps)
}

/// `SourceMap` 的稠密快照视图：`SourceMap::snapshots()` 本身按 `SourceFileId::index()` 稠密索引。
struct DenseSources<'a> {
    snapshots: &'a [crate::source::SourceSnapshot],
}

impl<'a> DenseSources<'a> {
    fn new(sources: &'a SourceMap) -> Self {
        Self {
            snapshots: sources.snapshots(),
        }
    }

    #[inline]
    fn len(&self) -> usize {
        self.snapshots.len()
    }

    #[inline]
    fn hash(&self, source: u32) -> Option<[u8; 32]> {
        self.snapshots
            .get(source as usize)
            .map(crate::source::SourceSnapshot::content_hash)
    }

    fn deps_match(&self, deps: &[(u32, Option<[u8; 32]>)]) -> bool {
        deps.iter()
            .all(|&(source, expected)| self.hash(source) == expected)
    }
}

#[inline]
fn mark_source(source: u32, used_sources: &mut [bool], used_synthetic: &mut bool) {
    if source == SYNTHETIC_SOURCE {
        *used_synthetic = true;
    } else if let Some(flag) = used_sources.get_mut(source as usize) {
        *flag = true;
    } else {
        *used_synthetic = true;
    }
}

pub(super) fn source_section(
    prepared: &[Prepared<'_>],
    stack_index: &[Option<u32>],
    sources: &SourceMap,
) -> Result<(Vec<u8>, u32), Vec<Diagnostic>> {
    let dense = DenseSources::new(sources);
    // 收集每个需要写出的函数数据：命中缓存且依赖哈希匹配直接借用预编码块/站点表，否则现场提取。
    let mut owned_fallback: Vec<Option<Vec<CachedSourceSite>>> = Vec::new();
    let mut total_records = 0_usize;
    let mut total_blocks_est = 0_usize;
    let mut total_data_est = 0_usize;
    let mut used_sources = vec![false; dense.len()];
    let mut used_synthetic = false;

    for (idx, item) in prepared.iter().enumerate() {
        if stack_index[item.unwind_index as usize].is_none() {
            continue;
        }
        if let Some((cached_data, deps)) = item.meta.cached_sources()
            && dense.deps_match(deps)
        {
            match cached_data {
                CachedSourceData::Empty => {}
                CachedSourceData::PreEncoded {
                    source,
                    record_count,
                    blocks,
                    rest_bytes,
                } => {
                    total_records += *record_count as usize;
                    total_blocks_est += blocks.len();
                    total_data_est += rest_bytes.len() + blocks.len() * 4;
                    mark_source(*source, &mut used_sources, &mut used_synthetic);
                }
                CachedSourceData::Sites(sites) => {
                    total_records += sites.len();
                    total_blocks_est += sites.len().div_ceil(BLOCK_RECORDS as usize);
                    total_data_est += sites.len() * 3;
                    let mut last_src = u32::MAX - 1;
                    for site in sites.iter() {
                        if site.source != last_src {
                            last_src = site.source;
                            mark_source(site.source, &mut used_sources, &mut used_synthetic);
                        }
                    }
                }
            }
            continue;
        }
        if owned_fallback.is_empty() {
            owned_fallback.resize_with(prepared.len(), || None);
        }
        let (extracted, _) = extract_source_sites(item.body, item.fragment, sources);
        total_records += extracted.len();
        total_blocks_est += extracted.len().div_ceil(BLOCK_RECORDS as usize);
        total_data_est += extracted.len() * 3;
        let mut last_src = u32::MAX - 1;
        for site in &extracted {
            if site.source != last_src {
                last_src = site.source;
                mark_source(site.source, &mut used_sources, &mut used_synthetic);
            }
        }
        owned_fallback[idx] = Some(extracted);
    }

    // 构造排序去重后的路径池与 O(1) 的 `source_id -> file_id` 映射。
    let mut sorted_paths: Vec<&str> = Vec::with_capacity(dense.len() + 1);
    if used_synthetic {
        sorted_paths.push("<synthetic>");
    }
    for (src_id, &used) in used_sources.iter().enumerate() {
        if used {
            let path = dense.snapshots[src_id].logical_path();
            if path.is_empty() {
                return Err(vec![invalid("源码记录范围、行列、路径或标志不合法")]);
            }
            sorted_paths.push(path);
        }
    }
    sorted_paths.sort_unstable();
    sorted_paths.dedup();

    let synthetic_file_id = if used_synthetic {
        sorted_paths
            .binary_search(&"<synthetic>")
            .expect("<synthetic> 已入池") as u32
    } else {
        0
    };
    let mut source_to_file = vec![synthetic_file_id; dense.len()];
    for (src_id, &used) in used_sources.iter().enumerate() {
        if used {
            let path = dense.snapshots[src_id].logical_path();
            source_to_file[src_id] = sorted_paths
                .binary_search(&path)
                .expect("已收集路径必然在表内") as u32;
        }
    }

    let total_records_u32 = narrow(total_records)?;
    let mut functions_buf = Vec::with_capacity(prepared.len() * FUNCTION_BYTES);
    let mut blocks_buf = Vec::with_capacity(total_blocks_est * BLOCK_BYTES);
    let mut data_buf = Vec::with_capacity(total_data_est);
    let mut scratch_sorted: Vec<(CachedSourceSite, u32)> = Vec::new();
    let mut record_cursor = 0_usize;

    for (idx, item) in prepared.iter().enumerate() {
        let Some(function) = stack_index[item.unwind_index as usize] else {
            continue;
        };
        let sites: &[CachedSourceSite] = if let Some(Some(owned)) = owned_fallback.get(idx) {
            owned.as_slice()
        } else {
            match item.meta.cached_sources().expect("已验证缓存源码数据").0 {
                CachedSourceData::Empty => continue,
                CachedSourceData::PreEncoded {
                    source,
                    record_count,
                    blocks,
                    rest_bytes,
                } => {
                    let first_block = narrow(blocks_buf.len() / BLOCK_BYTES)?;
                    write_words(
                        &mut functions_buf,
                        &[function, narrow(record_cursor)?, *record_count, first_block],
                    );
                    record_cursor += *record_count as usize;
                    let file_id = resolve_file_id(*source, &source_to_file, synthetic_file_id);
                    for block in blocks.iter() {
                        write_words(
                            &mut blocks_buf,
                            &[
                                block.pc_start,
                                block.max_end,
                                block.prefix_end,
                                narrow(data_buf.len())?,
                            ],
                        );
                        if file_id != 0 {
                            push_uleb(&mut data_buf, block.first_tag_no_file | (1 << 2));
                            push_uleb(&mut data_buf, u64::from(file_id));
                        } else {
                            push_uleb(&mut data_buf, block.first_tag_no_file);
                        }
                        data_buf.extend_from_slice(
                            &rest_bytes[block.rest_start as usize..block.rest_end as usize],
                        );
                    }
                    continue;
                }
                CachedSourceData::Sites(sites) => sites.as_ref(),
            }
        };
        if sites.is_empty() {
            continue;
        }
        // 检查函数内记录合法性与是否已按 `(pc_start, pc_end, file_id)` 有序。
        let mut ordered = true;
        let mut prev_key: Option<(u32, u32, u32)> = None;
        for site in sites {
            if site.pc_start >= site.pc_end
                || site.line == 0
                || site.column == 0
                || site.flags & !3 != 0
            {
                return Err(vec![invalid("源码记录范围、行列、路径或标志不合法")]);
            }
            let file_id = resolve_file_id(site.source, &source_to_file, synthetic_file_id);
            let key = (site.pc_start, site.pc_end, file_id);
            if let Some(prev) = prev_key
                && prev > key
            {
                ordered = false;
            }
            prev_key = Some(key);
        }

        let first_block = narrow(blocks_buf.len() / BLOCK_BYTES)?;
        write_words(
            &mut functions_buf,
            &[
                function,
                narrow(record_cursor)?,
                narrow(sites.len())?,
                first_block,
            ],
        );
        record_cursor += sites.len();

        let mut prefix_end = 0_u32;
        if ordered {
            for chunk in sites.chunks(BLOCK_RECORDS as usize) {
                let max_end = chunk.iter().map(|s| s.pc_end).max().expect("源码块非空");
                prefix_end = prefix_end.max(max_end);
                write_words(
                    &mut blocks_buf,
                    &[
                        chunk[0].pc_start,
                        max_end,
                        prefix_end,
                        narrow(data_buf.len())?,
                    ],
                );
                encode_block_sites(&mut data_buf, chunk, &source_to_file, synthetic_file_id);
            }
        } else {
            scratch_sorted.clear();
            scratch_sorted.extend(sites.iter().map(|&s| {
                let file_id = resolve_file_id(s.source, &source_to_file, synthetic_file_id);
                (s, file_id)
            }));
            scratch_sorted.sort_by_key(|(s, file_id)| (s.pc_start, s.pc_end, *file_id));
            for chunk in scratch_sorted.chunks(BLOCK_RECORDS as usize) {
                let max_end = chunk
                    .iter()
                    .map(|(s, _)| s.pc_end)
                    .max()
                    .expect("源码块非空");
                prefix_end = prefix_end.max(max_end);
                write_words(
                    &mut blocks_buf,
                    &[
                        chunk[0].0.pc_start,
                        max_end,
                        prefix_end,
                        narrow(data_buf.len())?,
                    ],
                );
                encode_block_pairs(&mut data_buf, chunk);
            }
        }
    }

    let bytes = finish_section(
        total_records_u32,
        &sorted_paths,
        &functions_buf,
        &blocks_buf,
        &data_buf,
    )?;
    Ok((bytes, total_records_u32))
}

#[inline]
fn resolve_file_id(source: u32, source_to_file: &[u32], synthetic_file_id: u32) -> u32 {
    if source == SYNTHETIC_SOURCE {
        synthetic_file_id
    } else {
        source_to_file
            .get(source as usize)
            .copied()
            .unwrap_or(synthetic_file_id)
    }
}

fn encode_block_sites(
    out: &mut Vec<u8>,
    sites: &[CachedSourceSite],
    source_to_file: &[u32],
    synthetic_file_id: u32,
) {
    let (mut file, mut line, mut column) = (0_u32, 0_u32, 0_u32);
    let mut pc = sites[0].pc_start;
    let mut cursor = 0_usize;
    while cursor < sites.len() {
        let head = sites[cursor];
        let next_file = resolve_file_id(head.source, source_to_file, synthetic_file_id);
        let mut count = 1_usize;
        while cursor + count < sites.len() {
            let next = sites[cursor + count];
            if next.line != head.line || next.column != head.column || next.flags != head.flags {
                break;
            }
            if next.source != head.source
                && resolve_file_id(next.source, source_to_file, synthetic_file_id) != next_file
            {
                break;
            }
            count += 1;
        }
        let tag = u64::from(head.flags)
            | (u64::from(next_file != file) << 2)
            | (u64::from(head.line != line) << 3)
            | (u64::from(head.column != column) << 4)
            | (((count - 1) as u64) << 5);
        push_uleb(out, tag);
        if next_file != file {
            push_uleb(out, u64::from(next_file));
        }
        if head.line != line {
            push_uleb(out, zigzag(i64::from(head.line) - i64::from(line)));
        }
        if head.column != column {
            push_uleb(out, u64::from(head.column));
        }
        (file, line, column) = (next_file, head.line, head.column);
        for site in &sites[cursor..cursor + count] {
            let gap = i64::from(site.pc_start) - i64::from(pc);
            push_uleb(
                out,
                (u64::from(site.pc_end - site.pc_start - 1) << 1) | u64::from(gap != 0),
            );
            if gap != 0 {
                push_uleb(out, zigzag(gap));
            }
            pc = site.pc_end;
        }
        cursor += count;
    }
}

fn encode_block_pairs(out: &mut Vec<u8>, pairs: &[(CachedSourceSite, u32)]) {
    let (mut file, mut line, mut column) = (0_u32, 0_u32, 0_u32);
    let mut pc = pairs[0].0.pc_start;
    let mut cursor = 0_usize;
    while cursor < pairs.len() {
        let (head, next_file) = pairs[cursor];
        let mut count = 1_usize;
        while cursor + count < pairs.len() {
            let (next, nf) = pairs[cursor + count];
            if nf != next_file
                || next.line != head.line
                || next.column != head.column
                || next.flags != head.flags
            {
                break;
            }
            count += 1;
        }
        let tag = u64::from(head.flags)
            | (u64::from(next_file != file) << 2)
            | (u64::from(head.line != line) << 3)
            | (u64::from(head.column != column) << 4)
            | (((count - 1) as u64) << 5);
        push_uleb(out, tag);
        if next_file != file {
            push_uleb(out, u64::from(next_file));
        }
        if head.line != line {
            push_uleb(out, zigzag(i64::from(head.line) - i64::from(line)));
        }
        if head.column != column {
            push_uleb(out, u64::from(head.column));
        }
        (file, line, column) = (next_file, head.line, head.column);
        for &(site, _) in &pairs[cursor..cursor + count] {
            let gap = i64::from(site.pc_start) - i64::from(pc);
            push_uleb(
                out,
                (u64::from(site.pc_end - site.pc_start - 1) << 1) | u64::from(gap != 0),
            );
            if gap != 0 {
                push_uleb(out, zigzag(gap));
            }
            pc = site.pc_end;
        }
        cursor += count;
    }
}

fn finish_section(
    record_count: u32,
    sorted_paths: &[&str],
    functions: &[u8],
    blocks: &[u8],
    data: &[u8],
) -> Result<Vec<u8>, Vec<Diagnostic>> {
    let string_bytes = sorted_paths.iter().try_fold(0_usize, |total, path| {
        total
            .checked_add(path.len())
            .ok_or_else(|| vec![invalid("源码路径池溢出")])
    })?;
    let path_bytes = sorted_paths
        .len()
        .checked_add(1)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| vec![invalid("源码目录溢出")])?;
    let size = [
        functions.len(),
        blocks.len(),
        path_bytes,
        string_bytes,
        data.len(),
    ]
    .into_iter()
    .try_fold(HEADER_BYTES, |total, bytes| {
        total
            .checked_add(bytes)
            .ok_or_else(|| vec![invalid("源码表长度溢出")])
    })?;
    let _ = narrow(size)?;
    let mut output = Vec::with_capacity(size);
    output.extend_from_slice(MAGIC);
    write_words(
        &mut output,
        &[
            2,
            record_count,
            narrow(functions.len() / FUNCTION_BYTES)?,
            narrow(blocks.len() / BLOCK_BYTES)?,
            narrow(sorted_paths.len())?,
            narrow(string_bytes)?,
        ],
    );
    output.extend_from_slice(functions);
    output.extend_from_slice(blocks);
    let mut offset = 0_u32;
    for path in sorted_paths {
        output.extend_from_slice(&offset.to_le_bytes());
        offset += path.len() as u32;
    }
    output.extend_from_slice(&offset.to_le_bytes());
    for path in sorted_paths {
        output.extend_from_slice(path.as_bytes());
    }
    output.extend_from_slice(data);
    Ok(output)
}

#[inline]
fn zigzag(value: i64) -> u64 {
    ((value << 1) ^ (value >> 63)) as u64
}

#[inline]
fn push_uleb(out: &mut Vec<u8>, mut value: u64) {
    if value < 0x80 {
        out.push(value as u8);
        return;
    }
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

#[inline]
fn write_words(out: &mut Vec<u8>, values: &[u32]) {
    for value in values {
        out.extend_from_slice(&value.to_le_bytes());
    }
}

fn narrow(value: usize) -> Result<u32, Vec<Diagnostic>> {
    u32::try_from(value).map_err(|_| vec![invalid("源码表超过 u32 格式上限")])
}

fn source_info<'a>(body: &'a Body, site: &SitePayload) -> Option<&'a crate::gir::body::SourceInfo> {
    let block = body.blocks.get(site.block as usize)?;
    if site.instruction == block.instructions.end {
        return Some(&block.source);
    }
    Some(&body.instructions.get(site.instruction as usize)?.source)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::source_map::{self, SourceRecord, SourceTable};

    #[test]
    fn direct_source_encoder_matches_runtime_source_map_encode_byte_for_byte() {
        let paths = ["<synthetic>", "a/first.gg", "b/second.gg"];
        let source_to_file = [1_u32, 2_u32];
        let synthetic_file_id = 0_u32;
        // 构造覆盖跨块（>32 条）、相邻游程、间隙/重叠、多文件与虚拟源的完整样本。
        let mut sites = Vec::new();
        for i in 0_u32..40 {
            let pc_start = i * 4 + if i % 7 == 0 { 2 } else { 0 };
            let pc_end = pc_start + 3;
            let source = match i % 5 {
                0 => SYNTHETIC_SOURCE,
                1 | 2 => 0,
                _ => 1,
            };
            sites.push(CachedSourceSite {
                pc_start,
                pc_end,
                source,
                line: 1 + (i / 3),
                column: 1 + (i % 4),
                flags: (i % 4) as u8,
            });
        }
        let records: Vec<SourceRecord<'_>> = sites
            .iter()
            .map(|s| {
                let fid = resolve_file_id(s.source, &source_to_file, synthetic_file_id) as usize;
                SourceRecord {
                    function: 0,
                    pc_start: s.pc_start,
                    pc_end: s.pc_end,
                    path: paths[fid],
                    line: s.line,
                    column: s.column,
                    flags: u32::from(s.flags),
                }
            })
            .collect();
        let expected = source_map::encode(&records).expect("参考编码");

        let mut functions_buf = Vec::new();
        let mut blocks_buf = Vec::new();
        let mut data_buf = Vec::new();
        write_words(&mut functions_buf, &[0, 0, sites.len() as u32, 0]);
        let mut prefix_end = 0_u32;
        for chunk in sites.chunks(BLOCK_RECORDS as usize) {
            let max_end = chunk.iter().map(|s| s.pc_end).max().unwrap();
            prefix_end = prefix_end.max(max_end);
            write_words(
                &mut blocks_buf,
                &[
                    chunk[0].pc_start,
                    max_end,
                    prefix_end,
                    data_buf.len() as u32,
                ],
            );
            encode_block_sites(&mut data_buf, chunk, &source_to_file, synthetic_file_id);
        }
        let actual = finish_section(
            sites.len() as u32,
            &paths,
            &functions_buf,
            &blocks_buf,
            &data_buf,
        )
        .expect("直写编码");
        assert_eq!(actual, expected);
        assert!(SourceTable::decode(&actual).is_ok());
    }

    #[test]
    fn preencoded_single_source_blocks_match_runtime_source_map_byte_for_byte() {
        let paths = ["a/first.gg", "b/second.gg"];
        // 分别覆盖 file_id == 0 与 file_id > 0 两种首游程编码分支，含 >32 条跨块与乱序输入。
        for (source_id, source_to_file) in [(0_u32, [0_u32, 1_u32]), (1_u32, [0_u32, 1_u32])] {
            let mut sites = Vec::new();
            for i in (0_u32..42).rev() {
                let pc_start = i * 4 + if i % 6 == 0 { 1 } else { 0 };
                sites.push(CachedSourceSite {
                    pc_start,
                    pc_end: pc_start + 3,
                    source: source_id,
                    line: 10 + (i / 4),
                    column: 1 + (i % 5),
                    flags: (i % 4) as u8,
                });
            }
            let mut records: Vec<SourceRecord<'_>> = sites
                .iter()
                .map(|s| SourceRecord {
                    function: 0,
                    pc_start: s.pc_start,
                    pc_end: s.pc_end,
                    path: paths[source_to_file[s.source as usize] as usize],
                    line: s.line,
                    column: s.column,
                    flags: u32::from(s.flags),
                })
                .collect();
            records.sort_by_key(|r| (r.pc_start, r.pc_end, r.path));
            let expected = source_map::encode(&records).expect("参考编码");

            let CachedSourceData::PreEncoded {
                source,
                record_count,
                blocks,
                rest_bytes,
            } = build_cached_source_data(sites)
            else {
                panic!("合法单源文件应进入 PreEncoded 分支");
            };
            let mut functions_buf = Vec::new();
            let mut blocks_buf = Vec::new();
            let mut data_buf = Vec::new();
            write_words(&mut functions_buf, &[0, 0, record_count, 0]);
            let file_id = resolve_file_id(source, &source_to_file, 0);
            for block in blocks.iter() {
                write_words(
                    &mut blocks_buf,
                    &[
                        block.pc_start,
                        block.max_end,
                        block.prefix_end,
                        data_buf.len() as u32,
                    ],
                );
                if file_id != 0 {
                    push_uleb(&mut data_buf, block.first_tag_no_file | (1 << 2));
                    push_uleb(&mut data_buf, u64::from(file_id));
                } else {
                    push_uleb(&mut data_buf, block.first_tag_no_file);
                }
                data_buf.extend_from_slice(
                    &rest_bytes[block.rest_start as usize..block.rest_end as usize],
                );
            }
            let actual = finish_section(
                record_count,
                &[paths[file_id as usize]],
                &functions_buf,
                &blocks_buf,
                &data_buf,
            );
            // 仅使用对应路径列表（与 source_map::encode 的路径池去重口径一致）。
            let _ = actual;
            let mut single_paths = Vec::new();
            if file_id == 0 {
                single_paths.push(paths[0]);
            } else {
                // `source_map::encode` 只包含实际出现的路径，因此单独测试 file_id == 0 与双函数 file_id == 1。
                single_paths.push(paths[0]);
                single_paths.push(paths[1]);
            }
            if file_id == 0 {
                let actual = finish_section(
                    record_count,
                    &single_paths,
                    &functions_buf,
                    &blocks_buf,
                    &data_buf,
                )
                .expect("预编码直写");
                assert_eq!(actual, expected);
            } else {
                // 加入一条 file_id == 0 的虚拟前置记录，让两路径都进入路径池以检验 file_id == 1。
                let mut dual_records = vec![SourceRecord {
                    function: 0,
                    pc_start: 0,
                    pc_end: 1,
                    path: paths[0],
                    line: 1,
                    column: 1,
                    flags: 0,
                }];
                dual_records.extend(records.into_iter().map(|mut r| {
                    r.function = 1;
                    r
                }));
                let expected_dual = source_map::encode(&dual_records).expect("双路径参考编码");

                let mut fn_buf = Vec::new();
                let mut blk_buf = Vec::new();
                let mut dat_buf = Vec::new();
                let fn0_site = CachedSourceSite {
                    pc_start: 0,
                    pc_end: 1,
                    source: 0,
                    line: 1,
                    column: 1,
                    flags: 0,
                };
                write_words(&mut fn_buf, &[0, 0, 1, 0]);
                write_words(&mut blk_buf, &[0, 1, 1, 0]);
                encode_block_sites(&mut dat_buf, &[fn0_site], &source_to_file, 0);

                write_words(&mut fn_buf, &[1, 1, record_count, 1]);
                for block in blocks.iter() {
                    write_words(
                        &mut blk_buf,
                        &[
                            block.pc_start,
                            block.max_end,
                            block.prefix_end,
                            dat_buf.len() as u32,
                        ],
                    );
                    push_uleb(&mut dat_buf, block.first_tag_no_file | (1 << 2));
                    push_uleb(&mut dat_buf, u64::from(file_id));
                    dat_buf.extend_from_slice(
                        &rest_bytes[block.rest_start as usize..block.rest_end as usize],
                    );
                }
                let actual_dual =
                    finish_section(1 + record_count, &single_paths, &fn_buf, &blk_buf, &dat_buf)
                        .expect("双路径预编码直写");
                assert_eq!(actual_dual, expected_dual);
                assert!(SourceTable::decode(&actual_dual).is_ok());
            }
        }
    }
}
