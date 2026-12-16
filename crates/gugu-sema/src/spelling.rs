//! 词法与语义诊断共用的 ASCII 拼写比较。调用方负责限定允许或可见的候选。
pub(crate) fn unique<'a>(name: &str, candidates: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    if name.len() < 3 {
        return None;
    }
    let mut near = candidates.filter(|candidate| candidate.len() >= 3 && one_edit(name, candidate));
    let first = near.next()?;
    near.next().is_none().then_some(first)
}

// 标识符仅允许 ASCII。跳过公共前缀后，剩余部分必须只相隔一次
// 插入、删除、替换或相邻交换，不构造候选字符串或编辑距离矩阵。
pub(crate) fn one_edit(left: &str, right: &str) -> bool {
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

#[cfg(test)]
mod tests {
    use super::unique;

    #[test]
    fn only_one_sufficiently_long_candidate_can_be_suggested() {
        assert_eq!(unique("code", ["cold", "core"].into_iter()), Some("core"));
        assert_eq!(unique("code", ["coda", "core"].into_iter()), None);
        assert_eq!(unique("Eq", ["Eqq"].into_iter()), None);
        assert_eq!(unique("Eqq", ["Eq"].into_iter()), None);
        assert_eq!(unique("known", ["known"].into_iter()), None);
    }
}
