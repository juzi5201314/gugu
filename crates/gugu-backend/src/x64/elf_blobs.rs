//! x64 ELF 的两条链接路径共用布局和回填逻辑。包含绝对地址的 blob 必须在
//! rt0 期间可写，重定位后才能随 RELRO 封闭；纯 RVA 元数据始终留在只读段。

use super::{BlobRelocation, PAGE, align_up, put_u64};
use crate::x64::codegen::BlobRelocationKind;
use foldhash::HashSet;

pub(super) struct Layout {
    /// 按原始 blob 顺序索引；实际地址不一定递增。
    pub addresses: Vec<u64>,
    pub ro_end: u64,
    pub rw_va: u64,
    pub reloc_va: u64,
    pub reloc_count: u64,
    pub relro_end: u64,
}

pub(super) fn layout<'a>(
    ro_va: u64,
    blobs: impl ExactSizeIterator<Item = (&'a str, usize)>,
    imports: usize,
    relocations: &[BlobRelocation],
    other_relocs: u64,
) -> Result<Layout, String> {
    let mut reloc_count = other_relocs;
    let mut absolute = HashSet::default();
    for reloc in relocations {
        if reloc.kind == BlobRelocationKind::Absolute {
            absolute.insert(reloc.blob.as_str());
            reloc_count = reloc_count.checked_add(1).ok_or("重定位条数溢出")?;
        }
    }
    let mut addresses = vec![0; blobs.len()];
    let mut deferred = Vec::with_capacity(absolute.len());
    let mut cursor = ro_va;
    for (index, (name, size)) in blobs.enumerate() {
        if absolute.contains(name) {
            deferred.push((index, size));
        } else {
            addresses[index] = place(&mut cursor, size)?;
        }
    }
    let ro_end = cursor;
    let rw_va = align_up(ro_end, PAGE)?;
    cursor = (imports as u64)
        .checked_mul(8)
        .and_then(|got| got.checked_add(128))
        .and_then(|bytes| rw_va.checked_add(bytes))
        .ok_or("GOT 布局越界")?;
    for (index, size) in deferred {
        addresses[index] = place(&mut cursor, size)?;
    }
    let reloc_va = align_up(cursor, 16)?;
    let relro_end = reloc_count
        .checked_mul(16)
        .and_then(|bytes| reloc_va.checked_add(bytes))
        .ok_or("重定位表越界")?;
    Ok(Layout {
        addresses,
        ro_end,
        rw_va,
        reloc_va,
        reloc_count,
        relro_end,
    })
}

fn place(cursor: &mut u64, size: usize) -> Result<u64, String> {
    let at = align_up(*cursor, 16)?;
    *cursor = at.checked_add(size as u64).ok_or("blob 布局越界")?;
    Ok(at)
}

impl Layout {
    /// 两种表示的链接期值都是 RVA；只有 Absolute 槽交给 rt0 再加加载偏移。
    pub(super) fn apply(
        &self,
        file: &mut [u8],
        relocations: &[BlobRelocation],
        relocs: &mut Vec<(u64, u64)>,
        locate: impl Fn(&str) -> Option<(usize, u64)>,
        resolve: impl Fn(&str) -> Option<u64>,
    ) -> Result<(), String> {
        let mut last = None;
        let mut seen = HashSet::with_capacity_and_hasher(relocations.len(), Default::default());
        for relocation in relocations {
            let name = relocation.blob.as_str();
            let (len, base) = match last {
                Some((previous, info)) if previous == name => info,
                _ => {
                    let info = locate(name).ok_or_else(|| format!("blob 重定位缺少 {name} 段"))?;
                    last = Some((name, info));
                    info
                }
            };
            if !relocation.offset.is_multiple_of(8) {
                return Err("blob 重定位偏移未对齐到 8 字节".to_owned());
            }
            if relocation
                .offset
                .checked_add(8)
                .is_none_or(|end| end > len as u64)
            {
                return Err("blob 重定位偏移越过 blob".to_owned());
            }
            let slot = base.checked_add(relocation.offset).ok_or("blob 偏移越界")?;
            if !seen.insert(slot) {
                return Err(format!("blob 重定位槽 {slot:#x} 重复"));
            }
            let symbol = relocation.symbol.as_str();
            let address =
                resolve(symbol).ok_or_else(|| format!("blob 重定位符号 {symbol} 没有地址"))?;
            put_u64(
                file,
                usize::try_from(slot).map_err(|_| "blob 偏移超出宿主")?,
                address,
            )?;
            if relocation.kind == BlobRelocationKind::Absolute {
                if !(self.rw_va..self.reloc_va).contains(&slot) {
                    return Err("blob 绝对地址槽不在 RELRO 内".to_owned());
                }
                relocs.push((slot, address));
            }
        }
        relocs.sort_by_key(|item| item.0);
        if relocs.len() as u64 != self.reloc_count {
            return Err("相对重定位计数与布局预估不一致".to_owned());
        }
        Ok(())
    }
}
