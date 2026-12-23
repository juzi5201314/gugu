//! Private A64 compilation and image-world entry points; no target registration.
pub use super::world::{BuildRequest, World, build, build_runtime};
use super::{
    Error, abi,
    alloc::{self, Allocation},
    frame::{self, Frame},
    layout,
    machine::Function,
};
use crate::{lir::body::Body, regalloc::RegisterFile};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LeafFragment {
    pub symbol: String,
    pub bytes: Vec<u8>,
    pub relocations: Vec<layout::Relocation>,
    pub layout: layout::Plan,
    pub frame: Frame,
    pub allocation: Allocation,
    pub selected: Function,
    pub runtime_sites: Vec<super::sites::RuntimeSite>,
    pub metadata: Option<super::metadata::Metadata>,
}

/// world 装配所需的最终机器片段；不保留选指与分配的中间状态。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImageFragment {
    pub symbol: String,
    pub bytes: Vec<u8>,
    pub relocations: Vec<layout::Relocation>,
    pub metadata: super::metadata::Metadata,
}

impl ImageFragment {
    pub(crate) fn from_leaf(fragment: LeafFragment) -> Result<Self, Error> {
        Ok(Self {
            symbol: fragment.symbol,
            bytes: fragment.bytes,
            relocations: fragment.relocations,
            metadata: fragment
                .metadata
                .ok_or_else(|| super::error("A64 函数缺少元数据"))?,
        })
    }

    /// 外部编码的片段须校验代码、重定位和 metadata；现算构造已在各阶段完成验证。
    pub(crate) fn verify(&self, body: &Body) -> Result<(), Error> {
        if self.symbol != super::abi::symbol(&body.instance)
            || self.bytes.is_empty()
            || !self.bytes.len().is_multiple_of(4)
        {
            return Err(super::error("A64 片段身份或代码对齐无效"));
        }
        let maps = crate::runtime::stackmap_codec::decode_tables(&self.metadata.stackmaps)
            .map_err(|error| super::error(&error.to_string()))?;
        if maps.functions.len() != 1
            || maps.functions[0].code_rva != 0
            || maps.functions[0].code_size as usize != self.bytes.len()
        {
            return Err(super::error("A64 片段 metadata 与代码范围不符"));
        }
        crate::runtime::stack::a64::FrameMetadata::load(
            &self.metadata.stackmaps,
            &self.metadata.unwind,
            0,
        )
        .map_err(|error| super::error(&error.to_string()))?;
        for site in &self.relocations {
            let offset =
                usize::try_from(site.offset).map_err(|_| super::error("A64 片段重定位偏移溢出"))?;
            let word = self
                .bytes
                .get(offset..)
                .and_then(|tail| tail.get(..4))
                .filter(|_| offset.is_multiple_of(4))
                .ok_or_else(|| super::error("A64 片段重定位越界或未对齐"))?;
            // 用零距离验证指令与重定位种类；实际地址仍由 world 链接器求解。
            super::relocation::patch(
                u32::from_le_bytes(word.try_into().expect("四字节指令")),
                site.relocation.kind,
                0,
                0,
            )?;
        }
        Ok(())
    }
}

pub fn compile_leaf(body: &Body) -> Result<LeafFragment, Error> {
    compile_with_registers(body, &abi::A64Registers)
}

/// The caller must reserve entry stack capacity; checked entries remain unsupported.
pub fn compile_function(body: &Body) -> Result<LeafFragment, Error> {
    compile_function_with_registers(body, &abi::A64Registers)
}

pub(crate) fn compile_function_with_registers(
    body: &Body,
    registers: &impl RegisterFile,
) -> Result<LeafFragment, Error> {
    compile(body, registers, false, None, None, None, None)
}

pub(crate) fn compile_with_registers(
    body: &Body,
    registers: &impl RegisterFile,
) -> Result<LeafFragment, Error> {
    compile(body, registers, true, None, None, None, None)
}

/// Checked entries, scalar roots, polls and mapped internal direct calls.
pub fn compile_runtime(
    body: &Body,
    bindings: &super::glue::RuntimeBindings,
) -> Result<LeafFragment, Error> {
    bindings.validate()?;
    compile(
        body,
        &abi::A64Registers,
        false,
        Some(bindings),
        None,
        None,
        None,
    )
}

pub(crate) fn compile_image(
    body: &Body,
    bindings: &super::glue::RuntimeBindings,
    symbols: &[(crate::lir::body::Symbol, String)],
    runtime_catalog: Option<&super::runtime::Catalog<'_>>,
    universe: Option<&crate::late::universe::TypeUniverse>,
) -> Result<LeafFragment, Error> {
    bindings.validate()?;
    compile(
        body,
        &abi::A64Registers,
        false,
        Some(bindings),
        Some(symbols),
        runtime_catalog,
        universe,
    )
}

fn compile(
    body: &Body,
    registers: &impl RegisterFile,
    leaf: bool,
    bindings: Option<&super::glue::RuntimeBindings>,
    symbols: Option<&[(crate::lir::body::Symbol, String)]>,
    runtime_catalog: Option<&super::runtime::Catalog<'_>>,
    universe: Option<&crate::late::universe::TypeUniverse>,
) -> Result<LeafFragment, Error> {
    let compile = || {
        for reg in registers.pool(abi::GPR, false) {
            if !abi::POOL.contains(reg) {
                return Err(super::error(
                    "register file exposes a reserved A64 register",
                ));
            }
        }
        let selected = if let Some(symbols) = symbols {
            super::select::select_image(body, symbols, runtime_catalog, universe)?
        } else if bindings.is_some() {
            super::select::select_runtime(body)?
        } else if leaf {
            super::select::select(body)?
        } else {
            super::select::select_function(body)?
        };
        if selected
            .blocks
            .iter()
            .flat_map(|block| &block.items)
            .any(|site| site.item.is_call())
            && registers
                .pool(abi::GPR, true)
                .iter()
                .any(|reg| !abi::CALLEE_SAVED.contains(&reg.0))
        {
            return Err(super::error(
                "cross-call register pool must contain only x19-x26",
            ));
        }
        let logical = if bindings.is_some() {
            super::metadata::logical(body)?
        } else {
            vec![]
        };
        let allocation = if bindings.is_some() {
            alloc::allocate_roots(&selected, registers, Some(body))?
        } else {
            alloc::allocate(&selected, registers)?
        };
        let mut frame = frame::layout(body, &allocation)?;
        if bindings.is_some() {
            frame::runtime_policy(body, &mut frame, runtime_catalog)?;
        }
        let (rewritten, anchors) =
            super::rewrite::rewrite_runtime(&selected, &allocation, &frame, bindings)?;
        let (bytes, layout, relocations) = layout::assemble_function(&rewritten)?;
        let runtime_sites = super::sites::resolve(&anchors, &layout, &frame)?;
        let metadata = if bindings.is_some() {
            Some(super::metadata::build(
                body,
                &allocation,
                &frame,
                layout.size,
                &runtime_sites,
                &logical,
            )?)
        } else {
            None
        };
        Ok(LeafFragment {
            symbol: abi::symbol(&body.instance),
            bytes,
            relocations,
            layout,
            frame,
            allocation,
            selected,
            runtime_sites,
            metadata,
        })
    };
    compile().map_err(|error: Error| {
        error
            .context(format!("A64 {}", body.name))
            .with_location(super::body_location(body))
    })
}
