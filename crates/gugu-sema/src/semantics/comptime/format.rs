//! comptime f-string 的静态格式化：把常量按已解析的格式说明交给 `std.fmt` 参照模型。
//!
//! 只有标量、string、Option/Result 形状、固定数组和元组有内建格式 trait 实现；其它常量
//! 不能在编译期格式化。标志与值类型的兼容规则与类型检查器共用 `flag_conflict`。

use super::super::model::Ty;
use super::eval::{ConstantValue, in_type};
use crate::string::fmt::{
    Formatter, ResolvedSpec, format_bool, format_char, format_float, format_float32, format_int,
    format_integer, format_str,
};
use crate::string::{FormatKind, ValueClass, flag_conflict};

/// 常量在标志兼容规则里的分类。
fn value_class(value: &ConstantValue, ty: Option<&Ty>) -> ValueClass {
    match value {
        ConstantValue::Int(_) if ty == Some(&Ty::Char) => ValueClass::Other,
        ConstantValue::Int(_) => ValueClass::Int,
        ConstantValue::Float(_) | ConstantValue::Float32(_) => ValueClass::Float,
        ConstantValue::String(_) => ValueClass::Str,
        _ => ValueClass::Other,
    }
}

/// 按格式说明渲染常量；失败文本说明格式码或标志与该值不兼容。
pub(super) fn render(
    value: &ConstantValue,
    ty: Option<&Ty>,
    spec: &ResolvedSpec,
) -> Result<String, &'static str> {
    let ty = ty.map(Ty::strip_refs);
    if let Some(conflict) = flag_conflict(spec, value_class(value, ty)) {
        return Err(conflict);
    }
    if !kind_applies(value, ty, spec.kind) {
        return Err("格式码没有适用于该值的格式 trait 实现");
    }
    let mut out = Formatter::new(spec.clone());
    write_value(&mut out, value, ty)?;
    Ok(out.finish())
}

/// 值是否具有该格式码对应的内建 trait 实现。
fn kind_applies(value: &ConstantValue, ty: Option<&Ty>, kind: FormatKind) -> bool {
    match kind {
        FormatKind::Print => printable(value),
        FormatKind::Debug => debuggable(value),
        FormatKind::Binary | FormatKind::Octal | FormatKind::LowerHex | FormatKind::UpperHex => {
            value_class(value, ty) == ValueClass::Int
        }
        FormatKind::LowerExponent | FormatKind::UpperExponent => {
            matches!(value, ConstantValue::Float(_) | ConstantValue::Float32(_))
        }
    }
}

fn printable(value: &ConstantValue) -> bool {
    match value {
        ConstantValue::Unit
        | ConstantValue::Int(_)
        | ConstantValue::Float(_)
        | ConstantValue::Float32(_)
        | ConstantValue::Bool(_)
        | ConstantValue::String(_) => true,
        ConstantValue::Array(items) | ConstantValue::Tuple(items) => items.iter().all(printable),
        ConstantValue::ResultOk(inner) | ConstantValue::ResultErr(inner) => printable(inner),
        ConstantValue::Struct(_) | ConstantValue::Type(_) | ConstantValue::ParsedSource(_) => false,
    }
}

fn debuggable(value: &ConstantValue) -> bool {
    match value {
        ConstantValue::Array(items) | ConstantValue::Tuple(items) => items.iter().all(debuggable),
        ConstantValue::ResultOk(inner) | ConstantValue::ResultErr(inner) => debuggable(inner),
        other => printable(other),
    }
}

fn write_value(
    out: &mut Formatter,
    value: &ConstantValue,
    ty: Option<&Ty>,
) -> Result<(), &'static str> {
    match value {
        ConstantValue::Unit => out.pad("()"),
        ConstantValue::Int(value) => match ty {
            Some(Ty::Char) => {
                let ch = u32::try_from(*value)
                    .ok()
                    .and_then(char::from_u32)
                    .ok_or("字符常量不是 Unicode 标量值")?;
                format_char(out, ch);
            }
            Some(ty @ Ty::Int { signed, bits }) => {
                let ConstantValue::Int(value) = in_type(ConstantValue::Int(*value), ty) else {
                    unreachable!("整数规范化保留整数类型")
                };
                format_integer(out, value, *signed, *bits);
            }
            _ => {
                let value = i64::try_from(*value).map_err(|_| "整数常量超出 int 范围")?;
                format_int(out, value);
            }
        },
        ConstantValue::Float(bits) if ty == Some(&Ty::Float(32)) => {
            format_float32(out, f64::from_bits(*bits) as f32)
        }
        ConstantValue::Float(bits) => format_float(out, f64::from_bits(*bits)),
        ConstantValue::Float32(bits) => format_float32(out, f32::from_bits(*bits)),
        ConstantValue::Bool(value) => format_bool(out, *value),
        ConstantValue::String(text) => format_str(out, text),
        ConstantValue::Array(items) => write_sequence(out, items, None, ty)?,
        ConstantValue::Tuple(items) => write_sequence(out, items, Some(""), ty)?,
        ConstantValue::ResultOk(inner) => {
            write_sequence(out, std::slice::from_ref(inner), Some("Ok"), ty)?
        }
        ConstantValue::ResultErr(inner) => {
            write_sequence(out, std::slice::from_ref(inner), Some("Err"), ty)?
        }
        ConstantValue::Struct(_) | ConstantValue::Type(_) | ConstantValue::ParsedSource(_) => {
            return Err("该常量没有内建格式 trait 实现");
        }
    }
    Ok(())
}

/// 数组用 list 形状，元组与 Ok/Err 用 tuple 形状；元素按 Debug 递归写入。
fn write_sequence(
    out: &mut Formatter,
    items: &[ConstantValue],
    tuple_name: Option<&str>,
    ty: Option<&Ty>,
) -> Result<(), &'static str> {
    let mut failure = None;
    let mut builder = match tuple_name {
        Some(name) => out.debug_tuple(name),
        None => out.debug_list(),
    };
    for (i, item) in items.iter().enumerate() {
        let child_ty = match ty {
            Some(Ty::Tuple(fields)) => fields.get(i),
            Some(Ty::Array(element, _) | Ty::Slice(element)) => Some(element.as_ref()),
            Some(Ty::Result(ok, err)) => Some(if tuple_name == Some("Err") {
                err.as_ref()
            } else {
                ok.as_ref()
            }),
            Some(Ty::Named(_, args)) => args.get(usize::from(tuple_name == Some("Err"))),
            _ => None,
        };
        builder.entry(|child| {
            if let Err(error) = write_value(child, item, child_ty.map(Ty::strip_refs)) {
                failure = Some(error);
            }
        });
    }
    builder.finish();
    failure.map_or(Ok(()), Err)
}
