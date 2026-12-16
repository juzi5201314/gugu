//! 拼写提示只看当前可见的名字，不能产生新的引用或改变正常查找。
use super::super::traits::{Obligation, select};
use super::*;

pub(in super::super) fn unique<'a>(
    name: &str,
    candidates: impl Iterator<Item = &'a str>,
) -> Option<&'a str> {
    if name.len() < 3 {
        return None;
    }
    let mut near = candidates.filter(|candidate| candidate.len() >= 3 && one_edit(name, candidate));
    let first = near.next()?;
    near.next().is_none().then_some(first)
}

impl Checker<'_, '_> {
    /// 仅在失败的点调用上使用。重走正常的接收者查找，不实例化调用、不检查实参。
    pub(super) fn method_suggestion(
        &self,
        receiver: &Ty,
        name: &str,
        arity: usize,
        assumptions: &[Obligation],
    ) -> Option<&str> {
        if name.len() < 3
            || receiver.contains_inference()
            || self.model.find_field(receiver, name).is_some()
        {
            return None;
        }
        let mut found = None;
        for implementation in &self.model.traits.implementations {
            if implementation.interface.is_some()
                || !select::matches(
                    &implementation.self_ty,
                    receiver.strip_refs(),
                    &mut BTreeMap::new(),
                )
            {
                continue;
            }
            for candidate in implementation.members.keys() {
                if candidate.len() < 3
                    || !one_edit(name, candidate)
                    || self.model.find_field(receiver, candidate).is_some()
                {
                    continue;
                }
                let (_, _, Ok(Some(method))) =
                    self.probe_receiver(receiver, None, candidate, assumptions)
                else {
                    continue;
                };
                if method.implementation != Some(implementation.definition)
                    || method.interface.is_some()
                    || !method.receiver
                    || method.unsafety
                    || !method
                        .signature
                        .signature()
                        .is_some_and(|(parameters, _)| parameters.len() == arity + 1)
                {
                    continue;
                }
                if found.is_some() {
                    return None;
                }
                found = Some(candidate.as_str());
            }
        }
        found
    }

    pub(super) fn local_suggestion(&self, name: &str, read: bool) -> Option<&str> {
        let candidates = self.state.names.iter().filter_map(|(&symbol, &slot)| {
            // 进入闭包会清空初始化位以记录捕获的读写顺序；
            // 外层槽能否被读取要到调用或转移闭包时再判断。
            if matches!(self.slots[slot].ty.strip_refs(), Ty::Error)
                || (read
                    && self.slot_is_local(slot)
                    && self.state.initialized.get(slot) != Some(&true))
            {
                return None;
            }
            Some(self.model.name(self.module, symbol))
        });
        unique(name, candidates)
    }
}

// 标识符仅允许 ASCII。跳过公共前缀后，剩余部分必须只相隔一次
// 插入、删除、替换或相邻交换，不构造候选字符串或编辑距离矩阵。
fn one_edit(left: &str, right: &str) -> bool {
    if left.len().abs_diff(right.len()) > 1 {
        return false;
    }
    let common = left
        .bytes()
        .zip(right.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    let left = &left.as_bytes()[common..];
    let right = &right.as_bytes()[common..];
    match (left, right) {
        ([_, tail @ ..], other) if tail == other => true,
        (other, [_, tail @ ..]) if tail == other => true,
        ([_, a @ ..], [_, b @ ..]) if a == b => true,
        ([a, b, rest @ ..], [x, y, other @ ..]) => a == y && b == x && rest == other,
        _ => false,
    }
}
