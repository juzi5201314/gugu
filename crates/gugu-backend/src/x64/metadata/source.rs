use super::*;
use crate::runtime::source_map::{self, SourceRecord};

pub(super) fn source_section(
    prepared: &[Prepared<'_>],
    stack_index: &[Option<u32>],
    sources: &SourceMap,
) -> Result<(Vec<u8>, u32), Vec<Diagnostic>> {
    let mut records = Vec::new();
    for item in prepared {
        let Some(function) = stack_index[item.unwind_index as usize] else {
            continue;
        };
        for site in &item.fragment.sites {
            if let Some(record) = source_record(item.body, site, function, sources) {
                records.push(record);
            }
        }
    }
    records.sort_by(|left, right| {
        (left.function, left.pc_start, left.pc_end, left.path).cmp(&(
            right.function,
            right.pc_start,
            right.pc_end,
            right.path,
        ))
    });
    let bytes = source_map::encode(&records).map_err(|error| vec![invalid(error.message())])?;
    Ok((bytes, records.len() as u32))
}

fn source_record<'a>(
    body: &Body,
    site: &SitePayload,
    function: u32,
    sources: &'a SourceMap,
) -> Option<SourceRecord<'a>> {
    if site.bytes.1 <= site.bytes.0 {
        return None;
    }
    let info = source_info(body, site)?;
    let location = &info.location;
    let snapshot = sources.snapshot(SourceFileId::new(location.source));
    let path = snapshot
        .map(|snapshot| snapshot.logical_path())
        .unwrap_or("<synthetic>");
    let (line, column) = snapshot
        .and_then(|snapshot| {
            snapshot
                .line_column(location.start as usize)
                .ok()
                .map(|position| (position.line, position.column))
        })
        .unwrap_or((1, 1));
    let mut flags = 0_u32;
    if site.op == "Trap"
        || site.op == "ResumePanic"
        || site
            .cold_edges
            .iter()
            .any(|edge| matches!(edge.kind, super::super::inst::ColdEdgeKind::Trap))
    {
        flags |= 1;
    }
    if location.expansion != 0 || snapshot.is_none() {
        flags |= 1 << 1;
    }
    Some(SourceRecord {
        function,
        pc_start: site.bytes.0,
        pc_end: site.bytes.1,
        path,
        line,
        column,
        flags,
    })
}

fn source_info<'a>(body: &'a Body, site: &SitePayload) -> Option<&'a crate::gir::body::SourceInfo> {
    let block = body.blocks.get(site.block as usize)?;
    if site.instruction == block.instructions.end {
        return Some(&block.source);
    }
    Some(&body.instructions.get(site.instruction as usize)?.source)
}
