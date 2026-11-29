use super::{ConstantValue, ItemKind, Model, Ty};
use crate::Diagnostic;
use std::collections::HashSet;

impl Model<'_> {
    pub(super) fn collect_discriminants(&mut self) -> Result<(), Diagnostic> {
        for index in 0..self.nominal.len() {
            let nominal = &self.nominal[index];
            let definition = nominal.definition;
            let module = &self.modules[definition.module];
            let item = &module.arena.items[definition.item.0 as usize];
            let ItemKind::Enum { variants, .. } = item.kind else {
                continue;
            };
            let mut discriminants = Vec::with_capacity(nominal.variants.len());
            let mut seen = HashSet::with_capacity(nominal.variants.len());
            let mut next = Some(0_i64);
            for (offset, variant) in variants.as_slice(&module.arena.variants).iter().enumerate() {
                if !module
                    .configured
                    .variant_active(variants.start as usize + offset)
                {
                    continue;
                }
                let value = if let Some(expression) = variant.discriminant {
                    let span = &module.arena.exprs[expression.0 as usize].span;
                    if nominal.repr.tag.is_none() {
                        return Err(self.error_at(span, "显式枚举判别值需要整数 repr"));
                    }
                    // 用宽整数求值后检查 int 范围，不能让 int 归一化先截断越界值。
                    let value = self.constant_value(
                        definition.module,
                        expression,
                        &Ty::Int {
                            signed: true,
                            bits: 128,
                        },
                    )?;
                    let ConstantValue::Int(value) = value else {
                        return Err(self.error_at(span, "枚举判别值需要整数常量"));
                    };
                    i64::try_from(value)
                        .map_err(|_| self.error_at(span, "枚举判别值必须是合法 int 值"))?
                } else {
                    next.ok_or_else(|| self.error_at(&variant.name_span, "隐式枚举判别值溢出"))?
                };
                let span = variant
                    .discriminant
                    .map_or(&variant.name_span, |expression| {
                        &module.arena.exprs[expression.0 as usize].span
                    });
                if let Some((signed, bits)) = nominal.repr.tag
                    && !fits_repr(value, signed, bits)
                {
                    return Err(self.error_at(span, "枚举判别值超出整数 repr 范围"));
                }
                if !seen.insert(value) {
                    return Err(self.error_at(span, "枚举判别值不能重复"));
                }
                discriminants.push(value);
                next = value.checked_add(1);
            }
            self.nominal[index].discriminants = discriminants;
        }
        Ok(())
    }
}

fn fits_repr(value: i64, signed: bool, bits: u16) -> bool {
    if signed {
        bits >= 64 || (-(1_i64 << (bits - 1))..(1_i64 << (bits - 1))).contains(&value)
    } else {
        value >= 0 && (bits >= 64 || (value as u64) < (1_u64 << bits))
    }
}
