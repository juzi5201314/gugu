use super::{Builder, Diagnostic, TypeKind, invalid};
use crate::body::{Condition, Op, Origin, Type, ValueId, ValueType};

impl Builder<'_> {
    pub(super) fn variant_index(
        &mut self,
        pointer: ValueId,
        ty: u32,
    ) -> Result<ValueId, Diagnostic> {
        let TypeKind::Aggregate {
            tag_bytes,
            discriminants,
            ..
        } = self.kind(ty)
        else {
            return Err(invalid("判别值读取要求 enum 布局"));
        };
        debug_assert!(matches!(*tag_bytes, 1 | 2 | 4 | 8 | 16));
        let bytes = (*tag_bytes).min(8);
        let dense = discriminants
            .iter()
            .enumerate()
            .all(|(index, value)| *value == index as i64);
        let discriminants = if dense {
            Vec::new()
        } else {
            discriminants.clone()
        };
        let tag = self.load(
            pointer,
            ValueType::scalar(super::storage::integer_type(u16::from(bytes) * 8)),
            1,
            false,
        );
        let tag = self.integer_resize(tag, Type::I64, false);
        if dense {
            return Ok(tag);
        }
        // 语义 IR 使用稠密变体编号；只有存储边界使用 repr 判别值。
        let mask = u64::MAX >> (64 - bytes * 8);
        let mut index = self.constant(0, Type::I64);
        for (ordinal, discriminant) in discriminants.iter().enumerate().skip(1) {
            let expected = self.constant(*discriminant as u64 & mask, Type::I64);
            let equal = self.compare_value(Condition::Eq, false, tag, expected);
            let selected = self.constant(ordinal as u64, Type::I64);
            index = self.emit_one(
                Op::Select,
                &[equal, selected, index],
                ValueType::scalar(Type::I64),
                Origin::None,
            );
        }
        Ok(index)
    }

    pub(super) fn discriminant_store(
        &mut self,
        address: ValueId,
        ty: u32,
        variant: u32,
    ) -> Result<(), Diagnostic> {
        if let TypeKind::Aggregate {
            tag_bytes,
            discriminants,
            ..
        } = self.kind(ty)
            && *tag_bytes != 0
        {
            let bytes = *tag_bytes;
            debug_assert!(matches!(bytes, 1 | 2 | 4 | 8 | 16));
            debug_assert!((variant as usize) < discriminants.len());
            let discriminant = discriminants[variant as usize];
            let width = super::storage::integer_type(u16::from(bytes.min(8)) * 8);
            let mask = u64::MAX >> (64 - bytes.min(8) * 8);
            let value = self.constant(discriminant as u64 & mask, width);
            self.store(address, value, 1, false);
            if bytes == 16 {
                let upper = self.offset(address, 8);
                let extension =
                    self.constant(if discriminant < 0 { u64::MAX } else { 0 }, Type::I64);
                self.store(upper, extension, 1, false);
            }
        }
        Ok(())
    }
}
