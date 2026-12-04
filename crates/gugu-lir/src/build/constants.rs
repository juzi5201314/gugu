use super::{Builder, Diagnostic, TypeKind, invalid};
use crate::body::{Provenance, ValueId};
use crate::gir::body::{
    ConstId, ConstValue, LocalKind, Operand, Rvalue, StatementKind, Terminator,
};

impl Builder<'_> {
    pub(super) fn constant_storage(&self, addressed: &[bool]) -> Vec<Option<ConstId>> {
        // LocalId 是 locals 的连续下标；每槽仅允许一次直接常量定义，不能与用户可写槽共享地址。
        debug_assert_eq!(addressed.len(), self.gir.locals.len());
        let mut constants = vec![None; self.gir.locals.len()];
        let mut written = vec![false; self.gir.locals.len()];
        let mut record = |local: usize, constant| {
            constants[local] = if written[local] { None } else { constant };
            written[local] = true;
        };
        for statement in &self.gir.statements {
            match &statement.kind {
                StatementKind::Assign(place, value) => {
                    let constant = match value {
                        Rvalue::Use(Operand::Constant(constant)) if place.is_local() => {
                            Some(*constant)
                        }
                        _ => None,
                    };
                    record(place.local.index(), constant);
                }
                StatementKind::SetDiscriminant { place, .. } => record(place.local.index(), None),
                StatementKind::GcWrite {
                    owner, destination, ..
                } => {
                    record(owner.local.index(), None);
                    record(destination.local.index(), None);
                }
                StatementKind::ScopedViewBegin { token, .. }
                | StatementKind::ScopedViewEnd { token } => record(token.index(), None),
                StatementKind::PlatformCall {
                    destination: Some(place),
                    ..
                }
                | StatementKind::RuntimeMachineCall {
                    destination: Some(place),
                    ..
                }
                | StatementKind::Atomic {
                    destination: Some(place),
                    ..
                }
                | StatementKind::Volatile {
                    destination: Some(place),
                    ..
                } => {
                    record(place.local.index(), None);
                }
                _ => {}
            }
        }
        for block in &self.gir.blocks {
            match &block.terminator {
                Terminator::Call { destination, .. }
                | Terminator::Suspend {
                    destination: Some(destination),
                    ..
                } => {
                    record(destination.local.index(), None);
                }
                Terminator::SelectCommit { index, .. } => record(index.index(), None),
                _ => {}
            }
        }
        for (index, constant) in constants.iter_mut().enumerate() {
            let local = &self.gir.locals[index];
            if local.kind != LocalKind::Temporary
                || local.element_initialization
                || addressed[index]
                || constant.is_some_and(|id| {
                    let value = &self.gir.constants[id.index()].value;
                    !matches!(value, ConstValue::Aggregate(_) | ConstValue::Bytes(_))
                        || !self.is_bit_constant(value, local.ty.0)
                })
            {
                *constant = None;
            }
        }
        constants
    }

    pub(super) fn is_bit_constant(&self, value: &ConstValue, ty: u32) -> bool {
        if !self.layout(ty).passing.is_pure_bits() {
            return false;
        }
        match value {
            ConstValue::Unit
            | ConstValue::Bool(_)
            | ConstValue::Integer(_)
            | ConstValue::Float(_)
            | ConstValue::Char(_)
            | ConstValue::Type(_)
            | ConstValue::Bytes(_) => true,
            ConstValue::Aggregate(values) => match self.kind(ty) {
                TypeKind::Array { element, .. } => values
                    .iter()
                    .all(|value| self.is_bit_constant(value, *element)),
                TypeKind::Aggregate {
                    tag_bytes: 0,
                    variants,
                    ..
                } if variants.len() == 1 => {
                    values.len() == variants[0].len()
                        && values
                            .iter()
                            .zip(&variants[0])
                            .all(|(value, field)| self.is_bit_constant(value, field.ty))
                }
                TypeKind::Unit => values.is_empty(),
                _ => false,
            },
            _ => false,
        }
    }

    pub(super) fn bit_constant(
        &mut self,
        value: &ConstValue,
        ty: u32,
    ) -> Result<ValueId, Diagnostic> {
        debug_assert!(self.is_bit_constant(value, ty));
        let layout = self
            .layout(ty)
            .layout
            .ok_or_else(|| invalid("只读常量缺少布局"))?;
        let size = usize::try_from(layout.size).map_err(|_| invalid("只读常量大小越界"))?;
        let align = u32::try_from(layout.align).map_err(|_| invalid("只读常量对齐越界"))?;
        let mut bytes = vec![0; size];
        self.write_constant_bytes(value, ty, &mut bytes)?;
        Ok(self.aligned_data(bytes, align, Provenance::Metadata))
    }

    fn write_constant_bytes(
        &self,
        value: &ConstValue,
        ty: u32,
        bytes: &mut [u8],
    ) -> Result<(), Diagnostic> {
        match value {
            ConstValue::Unit => {}
            ConstValue::Bool(value) => bytes.copy_from_slice(&[u8::from(*value)]),
            ConstValue::Integer(value) => {
                bytes.copy_from_slice(&value.to_le_bytes()[..bytes.len()])
            }
            ConstValue::Char(value) => bytes.copy_from_slice(&u32::from(*value).to_le_bytes()),
            ConstValue::Type(key) => {
                let value = self
                    .mono
                    .universe
                    .type_id(key)
                    .ok_or_else(|| invalid("TypeId 引用了冻结类型表以外的类型"))?;
                bytes.copy_from_slice(&value.to_le_bytes());
            }
            ConstValue::Float(value) => {
                if matches!(self.kind(ty), TypeKind::Float(32)) {
                    bytes.copy_from_slice(&(f64::from_bits(*value) as f32).to_bits().to_le_bytes());
                } else {
                    bytes.copy_from_slice(&value.to_le_bytes());
                }
            }
            ConstValue::Bytes(value) => bytes.copy_from_slice(value),
            ConstValue::Aggregate(values) => {
                for ((offset, ty), value) in
                    self.fields(ty, 0, values.len())?.into_iter().zip(values)
                {
                    let offset = usize::try_from(offset).expect("常量字段偏移");
                    let size = usize::try_from(self.layout(ty).layout.expect("常量字段布局").size)
                        .expect("常量字段大小");
                    self.write_constant_bytes(value, ty, &mut bytes[offset..offset + size])?;
                }
            }
            _ => return Err(invalid("只读数据常量包含非 bit 值")),
        }
        Ok(())
    }
}
