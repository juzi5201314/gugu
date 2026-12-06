//! 内建函数表的 A64 层：持久化最终代码、符号重定位与栈图，安装时跳过选指和分配。
//!
//! 常量池编号与调用方指定的 runtime 入口在安装时重绑；类型宇宙编号写入立即数的分配
//! 指令不录制机器层。只有 LIR 确认未被压缩策略或整程序优化改写的 body 可以安装。

use super::{
    Error,
    codegen::{self, ImageFragment},
    contract,
    glue::{ForeignBindings, RuntimeBindings},
    inst::RelocKind,
    layout,
    metadata::Metadata,
    runtime::Catalog,
};
use crate::{
    late::universe::TypeUniverse,
    lir::{
        self,
        body::{Body, Op, Symbol},
    },
    runtime::{RuntimeFunctionArtifactV1, RuntimePrebuiltV1},
    x64::mangle,
};
use gugu_gir::functions::InstalledFunctions;
use serde::{Deserialize, Serialize};

const SCHEMA: u32 = 1;
const MORESTACK: &str = "__gugu_a64_record_morestack";
const SAFEPOINT: &str = "__gugu_a64_record_safepoint";
const FOREIGN: &str = "__gugu_a64_record_foreign";
const DIRTY: &str = "__gugu_a64_record_dirty";

#[derive(Serialize, Deserialize)]
enum Target {
    Symbol(String),
    Data(u32),
    Morestack,
    Safepoint,
    Foreign,
    Dirty,
}

#[derive(Serialize, Deserialize)]
struct Relocation {
    offset: u64,
    kind: RelocKind,
    target: Target,
    addend: i64,
}

#[derive(Serialize, Deserialize)]
struct RecordedFragment {
    target: String,
    symbol: String,
    bytes: Vec<u8>,
    relocations: Vec<Relocation>,
    metadata: Metadata,
}

/// 本层版本按名称排序；安装端与物化时的完整集合精确匹配。
pub fn revisions() -> Vec<(String, u32)> {
    vec![
        ("a64.allocation".into(), contract::ALLOCATION_REVISION),
        ("a64.codegen".into(), SCHEMA),
        ("a64.encoder".into(), contract::ENCODER_REVISION),
        ("a64.lowering".into(), contract::LOWERING_REVISION),
        ("a64.metadata".into(), contract::METADATA_REVISION),
    ]
}

/// 分配指令把当前类型宇宙编号编码为立即数，只能在该 world 内生成机器码。
pub fn recordable(body: &Body) -> bool {
    !body
        .instructions
        .iter()
        .any(|instruction| matches!(instruction.op, Op::GcAlloc { .. } | Op::RegionAlloc { .. }))
}

fn recording_bindings() -> RuntimeBindings {
    RuntimeBindings {
        morestack_or_poll: MORESTACK.into(),
        safepoint_slow: SAFEPOINT.into(),
        foreign: Some(ForeignBindings {
            ordinary_dispatch: FOREIGN.into(),
            dirty_dispatch: DIRTY.into(),
        }),
    }
}

fn recording_symbols(body: &Body) -> Vec<(Symbol, String)> {
    body.instructions
        .iter()
        .filter_map(|instruction| {
            let Op::SymbolAddr(symbol) = &instruction.op else {
                return None;
            };
            let name = match symbol {
                Symbol::Data(index) => format!("__gugu_a64_record_data_{index}"),
                Symbol::External { .. } => return None,
                _ => mangle::mangle_symbol(symbol),
            };
            Some((symbol.clone(), name))
        })
        .collect()
}

/// 使用现算路径录制与 world 无关的片段，保留函数局部常量身份。
pub fn record(
    body: &Body,
    catalog: &Catalog<'_>,
    universe: &TypeUniverse,
) -> Result<Vec<u8>, Error> {
    if !recordable(body) {
        return Ok(Vec::new());
    }
    let symbols = recording_symbols(body);
    let fragment = ImageFragment::from_leaf(codegen::compile_image(
        body,
        &recording_bindings(),
        &symbols,
        Some(catalog),
        Some(universe),
    )?)?;
    let relocations = fragment
        .relocations
        .into_iter()
        .map(|site| {
            let target = match site.relocation.target.as_str() {
                MORESTACK => Target::Morestack,
                SAFEPOINT => Target::Safepoint,
                FOREIGN => Target::Foreign,
                DIRTY => Target::Dirty,
                name => symbols
                    .iter()
                    .find_map(|(symbol, candidate)| match symbol {
                        Symbol::Data(index) if candidate == name => Some(Target::Data(*index)),
                        _ => None,
                    })
                    .unwrap_or_else(|| Target::Symbol(name.to_owned())),
            };
            Relocation {
                offset: site.offset,
                kind: site.relocation.kind,
                target,
                addend: site.relocation.addend,
            }
        })
        .collect();
    crate::canonical::to_vec(&RecordedFragment {
        target: body.target.clone(),
        symbol: fragment.symbol,
        bytes: fragment.bytes,
        relocations,
        metadata: fragment.metadata,
    })
    .map_err(|_| super::error("A64 内建机器片段不能编码"))
}

/// 本次编译的可安装分区；实例索引和安装位来自同一个冻结 LIR world。
#[derive(Clone, Copy)]
pub struct Functions<'a> {
    lir: &'a lir::Validated,
    installed: &'a InstalledFunctions,
    entries: &'a [RuntimeFunctionArtifactV1],
}

impl<'a> Functions<'a> {
    pub fn new(
        lir: &'a lir::Validated,
        installed: &'a InstalledFunctions,
        prebuilt: Option<&'a RuntimePrebuiltV1>,
    ) -> Result<Self, Error> {
        let entries = if let Some(prebuilt) = prebuilt.filter(|table| !table.functions.is_empty()) {
            let declared: Vec<_> = prebuilt
                .function_revisions
                .iter()
                .filter(|(name, _)| name.starts_with("a64."))
                .cloned()
                .collect();
            if declared != revisions() {
                return Err(super::error(
                    "内建函数表的 A64 层 revision 与当前编译器不符",
                ));
            }
            prebuilt.functions_for(lir.optimization_goal())
        } else {
            &[]
        };
        Ok(Self {
            lir,
            installed,
            entries,
        })
    }

    pub(super) fn decode(
        &self,
        body: &Body,
        bindings: &RuntimeBindings,
        symbols: &[(Symbol, String)],
    ) -> Result<Option<ImageFragment>, Error> {
        let index = self
            .lir
            .bodies()
            .binary_search_by_key(&body.instance, |body| body.instance)
            .map_err(|_| super::error("A64 安装实例不在冻结 LIR world 中"))?;
        if !self.lir.installed()[index] {
            return Ok(None);
        }
        let frozen = &self.lir.bodies()[index];
        // 正常装配直接借用冻结 body；独立调用者传入副本时才逐字段核对。
        if !std::ptr::eq(body, frozen) && body != frozen {
            return Err(super::error("A64 安装 body 与冻结 LIR 不符")
                .with_location(super::body_location(body)));
        }
        let entry = self
            .installed
            .entry(self.entries, &body.instance)
            .ok_or_else(|| super::error("LIR 已安装实例不在 A64 内建函数表中"))?;
        if entry.a64.is_empty() {
            return Ok(None);
        }
        if !recordable(body) {
            return Err(super::error("A64 内建机器片段依赖当前类型宇宙编号"));
        }
        decode_recorded(&entry.a64, body, bindings, symbols).map(Some)
    }
}

pub(super) fn decode_recorded(
    bytes: &[u8],
    body: &Body,
    bindings: &RuntimeBindings,
    symbols: &[(Symbol, String)],
) -> Result<ImageFragment, Error> {
    let recorded: RecordedFragment = crate::canonical::from_slice(bytes)
        .map_err(|_| super::error("内建函数表的 A64 层不能解码"))?;
    if recorded.target != body.target {
        return Err(super::error("内建函数表的 A64 层目标与当前 body 不符"));
    }
    let relocations = recorded
        .relocations
        .into_iter()
        .map(|site| {
            let target = match site.target {
                Target::Symbol(name) => name,
                Target::Data(index) => symbols
                    .iter()
                    .find(|(symbol, _)| *symbol == Symbol::Data(index))
                    .map(|(_, name)| name.clone())
                    .ok_or_else(|| super::error("A64 内建机器片段的局部常量没有 world 绑定"))?,
                Target::Morestack => bindings.morestack_or_poll.clone(),
                Target::Safepoint => bindings.safepoint_slow.clone(),
                Target::Foreign | Target::Dirty => {
                    let foreign = bindings
                        .foreign
                        .as_ref()
                        .ok_or_else(|| super::error("A64 内建机器片段缺少 foreign 入口绑定"))?;
                    if matches!(site.target, Target::Foreign) {
                        foreign.ordinary_dispatch.clone()
                    } else {
                        foreign.dirty_dispatch.clone()
                    }
                }
            };
            Ok(layout::Relocation {
                offset: site.offset,
                relocation: super::encode::Relocation {
                    kind: site.kind,
                    target,
                    addend: site.addend,
                },
            })
        })
        .collect::<Result<_, Error>>()?;
    Ok(ImageFragment {
        symbol: recorded.symbol,
        bytes: recorded.bytes,
        relocations,
        metadata: recorded.metadata,
    })
}

#[cfg(test)]
mod tests;
