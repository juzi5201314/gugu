//! 元组没有可供静态遍历的初值。把标准库模板中的唯一调用按元素展开，
//! 再走普通 trait 选择、参数传递和元组构造；不造零值或读取未初始化字段。
use super::*;

pub(crate) fn is_template(module: &hir::Module, definition: hir::DefId) -> bool {
    let function = &module.definitions[definition.index()];
    function.name == "default_tuple"
        && function
            .location
            .as_ref()
            .is_some_and(|location| module.sources[location.source as usize].path == "std/mem.gg")
}

impl Expander<'_, '_> {
    pub(super) fn tuple_default(
        &mut self,
        bindings: &BTreeMap<String, Ty>,
    ) -> Result<(), Diagnostic> {
        let [dispatch] = self.source.dispatches.as_slice() else {
            return Err(invalid("元组默认构造模板必须只有一个派发"));
        };
        let Some((index, expression)) =
            self.source
                .expressions
                .iter()
                .enumerate()
                .find(|(_, expr)| {
                    matches!(&expr.kind, hir::ExprKind::Call {
                target: hir::CallTarget::Dispatch(0), receiver: None, arguments,
            } if arguments.is_empty())
                })
        else {
            return Err(invalid("元组默认构造模板缺少调用"));
        };
        if dispatch.member_name.as_deref() != Some("default") {
            return Err(invalid("元组默认构造模板没有调用 Default::default"));
        }
        let Ty::Tuple(elements) = self.context.type_at(dispatch.self_ty, bindings)? else {
            return Err(invalid("元组默认构造需要具体元组"));
        };
        let first = self.output.expression_ids.len() as u32;
        for element in elements {
            let ty = self.ty(&element)?;
            let signature = self.intern(hir::Type::Function {
                parameters: Vec::new(),
                result: ty,
            });
            let target = hir::CallTarget::Dispatch(self.output.dispatches.len() as u32);
            self.output.dispatches.push(hir::Dispatch {
                self_ty: ty,
                signature,
                ..dispatch.clone()
            });
            let field = hir::ExprId(self.output.expressions.len() as u32);
            self.output.expression_ids.push(field);
            self.output.expressions.push(hir::Expression {
                kind: hir::ExprKind::Call {
                    target,
                    receiver: None,
                    arguments: 0..0,
                },
                adjustments: 0..0,
                ..expression.clone()
            });
            self.output.expression_types.push(ty);
            self.output.expression_inputs.push(ty);
        }
        self.output.expressions[index].kind =
            hir::ExprKind::Tuple(first..self.output.expression_ids.len() as u32);
        Ok(())
    }
}
