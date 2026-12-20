use std::{cmp::Ordering, collections::BTreeSet, fmt};

/// 缺省分量用零补齐，同时保留原始精度和显式通配标记。
struct PartialVersion {
    version: Version,
    precision: usize,
    wildcard: bool,
}

/// SemVer 2.0.0 版本。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Version {
    major: u64,
    minor: u64,
    patch: u64,
    pre: Vec<String>,
    build: BuildSuffix,
}

/// 保留整个构建后缀，避免每个点分标识符单独分配。
#[derive(Clone, Default, Eq, Ord, PartialEq, PartialOrd)]
struct BuildSuffix(String);

impl BuildSuffix {
    fn parse(value: Option<&str>) -> Result<Self, String> {
        let Some(value) = value else {
            return Ok(Self::default());
        };
        for identifier in identifier_parts(value)? {
            validate_identifier(identifier, false)?;
        }
        Ok(Self(value.to_owned()))
    }
}

impl fmt::Debug for BuildSuffix {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut list = formatter.debug_list();
        if !self.0.is_empty() {
            list.entries(self.0.split('.'));
        }
        list.finish()
    }
}

impl Version {
    /// 解析规范 SemVer 文本。
    pub fn parse(input: &str) -> Result<Self, String> {
        let (without_build, build) = input
            .split_once('+')
            .map_or((input, None), |(value, build)| (value, Some(build)));
        let (core, pre) = without_build
            .split_once('-')
            .map_or((without_build, None), |(value, pre)| (value, Some(pre)));
        let mut components = core.split('.');
        let major = parse_number(components.next(), "major")?;
        let minor = parse_number(components.next(), "minor")?;
        let patch = parse_number(components.next(), "patch")?;
        if components.next().is_some() {
            return Err("版本必须恰好包含 major.minor.patch".to_owned());
        }
        Ok(Self {
            major,
            minor,
            patch,
            pre: parse_prerelease(pre)?,
            build: BuildSuffix::parse(build)?,
        })
    }

    /// 创建不含预发布和 build metadata 的版本。
    pub fn new(major: u64, minor: u64, patch: u64) -> Self {
        Self {
            major,
            minor,
            patch,
            pre: Vec::new(),
            build: BuildSuffix::default(),
        }
    }

    /// 返回 major 分量。
    pub fn major(&self) -> u64 {
        self.major
    }

    /// 返回 minor 分量。
    pub fn minor(&self) -> u64 {
        self.minor
    }

    /// 返回 patch 分量。
    pub fn patch(&self) -> u64 {
        self.patch
    }

    /// 判断版本是否为预发布版本。
    pub fn is_prerelease(&self) -> bool {
        !self.pre.is_empty()
    }

    fn precedence_cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| compare_prerelease(&self.pre, &other.pre))
    }

    fn prerelease_base(&self) -> (u64, u64, u64) {
        (self.major, self.minor, self.patch)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if let Some((first, rest)) = self.pre.split_first() {
            formatter.write_str("-")?;
            formatter.write_str(first)?;
            for part in rest {
                formatter.write_str(".")?;
                formatter.write_str(part)?;
            }
        }
        if !self.build.0.is_empty() {
            formatter.write_str("+")?;
            formatter.write_str(&self.build.0)?;
        }
        Ok(())
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        // 两个非空后缀都有共同的 `+` 前缀；缺省后缀仍排在非空后缀前。
        self.precedence_cmp(other)
            .then_with(|| self.build.cmp(&other.build))
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn parse_number(value: Option<&str>, field: &str) -> Result<u64, String> {
    let value = value.ok_or_else(|| format!("缺少 {field} 版本分量"))?;
    if value.is_empty() || (value.len() > 1 && value.starts_with('0')) {
        return Err(format!("{field} 不是规范十进制整数"));
    }
    value
        .parse()
        .map_err(|_| format!("{field} 超出无符号整数范围"))
}

fn identifier_parts(value: &str) -> Result<std::str::Split<'_, char>, String> {
    if value.is_empty() {
        return Err("版本标识符不能为空".to_owned());
    }
    Ok(value.split('.'))
}

fn validate_identifier(identifier: &str, reject_numeric_leading_zero: bool) -> Result<(), String> {
    if identifier.is_empty()
        || !identifier
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    {
        return Err(format!("非法版本标识符 `{identifier}`"));
    }
    if reject_numeric_leading_zero
        && identifier.len() > 1
        && identifier.bytes().all(|byte| byte.is_ascii_digit())
        && identifier.starts_with('0')
    {
        return Err(format!("数字版本标识符 `{identifier}` 不能有前导零"));
    }
    Ok(())
}

fn parse_prerelease(value: Option<&str>) -> Result<Vec<String>, String> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    identifier_parts(value)?
        .map(|identifier| {
            validate_identifier(identifier, true)?;
            Ok(identifier.to_owned())
        })
        .collect()
}

fn compare_prerelease(left: &[String], right: &[String]) -> Ordering {
    match (left.is_empty(), right.is_empty()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => left
            .iter()
            .zip(right)
            .map(|(left, right)| compare_identifier(left, right))
            .find(|ordering| *ordering != Ordering::Equal)
            .unwrap_or_else(|| left.len().cmp(&right.len())),
    }
}

fn compare_identifier(left: &str, right: &str) -> Ordering {
    let numeric = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
    match (numeric(left), numeric(right)) {
        // 解析时已拒绝前导零；先比位数再比字节，无需把标识符转换为定宽整数。
        (true, true) => left.len().cmp(&right.len()).then_with(|| left.cmp(right)),
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        (false, false) => left.cmp(right),
    }
}

/// 一个可组合的 SemVer 版本约束。
#[derive(Clone, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub struct VersionReq {
    comparators: Vec<Comparator>,
    prerelease_bases: BTreeSet<(u64, u64, u64)>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct Comparator {
    relation: Relation,
    version: Version,
    precision: usize,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Relation {
    Greater,
    GreaterEqual,
    Less,
    LessEqual,
    Exact,
    Caret,
    Tilde,
}

impl Comparator {
    fn matches(&self, version: &Version) -> bool {
        let bound = &self.version;
        let requested = [bound.major, bound.minor, bound.patch];
        let actual = [version.major, version.minor, version.patch];
        // 缩写只比较写出的数字前缀，不能把 >1.2 当成 >1.2.0。
        let order = if self.precision == 3 {
            version.precedence_cmp(bound)
        } else {
            actual[..self.precision].cmp(&requested[..self.precision])
        };
        let equal = order.is_eq() && (self.precision == 3 || !version.is_prerelease());
        match self.relation {
            Relation::Greater => order.is_gt(),
            Relation::GreaterEqual => order.is_gt() || equal,
            Relation::Less => order.is_lt(),
            Relation::LessEqual => order.is_lt() || equal,
            Relation::Exact => equal,
            Relation::Caret => {
                let width = requested
                    .iter()
                    .position(|&part| part != 0)
                    .map_or(self.precision, |index| index + 1);
                actual[..width] == requested[..width] && !order.is_lt()
            }
            Relation::Tilde => {
                let width = self.precision.min(2);
                actual[..width] == requested[..width] && (order.is_gt() || equal)
            }
        }
    }
}

impl VersionReq {
    /// 解析 Cargo 风格的 SemVer 约束。
    pub fn parse(input: &str) -> Result<Self, String> {
        let input = input.trim();
        if input.is_empty() {
            return Err("版本约束不能为空".to_owned());
        }
        if is_wildcard(input) {
            return Ok(Self::default());
        }
        let mut comparators = Vec::new();
        let mut prerelease_bases = BTreeSet::new();
        for part in input.split(',') {
            let part = part.trim();
            if part.is_empty() {
                return Err("版本约束不能包含空交集项".to_owned());
            }
            if is_wildcard(part) {
                return Err("单独的版本通配符不能与其它约束求交集".to_owned());
            }
            let comparator = parse_comparator(part)?;
            if comparator.version.is_prerelease() {
                prerelease_bases.insert(comparator.version.prerelease_base());
            }
            comparators.push(comparator);
        }
        Ok(Self {
            comparators,
            prerelease_bases,
        })
    }

    /// 判断一个版本是否满足约束。
    pub fn matches(&self, version: &Version) -> bool {
        (!version.is_prerelease() || self.prerelease_bases.contains(&version.prerelease_base()))
            && self
                .comparators
                .iter()
                .all(|comparator| comparator.matches(version))
    }
}

impl fmt::Display for VersionReq {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.comparators.is_empty() {
            return formatter.write_str("*");
        }
        for (index, comparator) in self.comparators.iter().enumerate() {
            if index > 0 {
                formatter.write_str(", ")?;
            }
            comparator.fmt(formatter)?;
        }
        Ok(())
    }
}

impl fmt::Display for Comparator {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self.relation {
            Relation::Greater => ">",
            Relation::GreaterEqual => ">=",
            Relation::Less => "<",
            Relation::LessEqual => "<=",
            Relation::Exact => "=",
            Relation::Caret => "^",
            Relation::Tilde => "~",
        })?;
        let version = &self.version;
        match self.precision {
            1 => write!(formatter, "{}", version.major),
            2 => write!(formatter, "{}.{}", version.major, version.minor),
            _ => version.fmt(formatter),
        }
    }
}

fn is_wildcard(text: &str) -> bool {
    text == "*" || text.eq_ignore_ascii_case("x")
}

fn parse_comparator(input: &str) -> Result<Comparator, String> {
    let (operator, value) = [">=", "<=", "^", "~", ">", "<", "="]
        .iter()
        .find_map(|operator| input.strip_prefix(operator).map(|value| (*operator, value)))
        .unwrap_or(("", input));
    let value = value.trim();
    if is_wildcard(value) {
        return Err(format!("版本约束 `{input}` 不能对通配符使用 `{operator}`"));
    }
    let PartialVersion {
        version,
        precision,
        wildcard,
    } = parse_partial_version(value)?;
    let relation = match operator {
        ">" => Relation::Greater,
        ">=" => Relation::GreaterEqual,
        "<" => Relation::Less,
        "<=" => Relation::LessEqual,
        "=" => Relation::Exact,
        "" if wildcard => Relation::Exact,
        "" | "^" => Relation::Caret,
        "~" => Relation::Tilde,
        _ => return Err(format!("未知版本运算符 `{operator}`")),
    };
    Ok(Comparator {
        relation,
        version,
        precision,
    })
}

fn parse_partial_version(input: &str) -> Result<PartialVersion, String> {
    let (without_build, build) = input
        .split_once('+')
        .map_or((input, None), |(value, build)| (value, Some(build)));
    let (without_pre, pre) = without_build
        .split_once('-')
        .map_or((without_build, None), |(value, pre)| (value, Some(pre)));
    let mut numbers = [0; 3];
    let mut precision = 0;
    let mut wildcard = false;
    for (index, component) in without_pre.split('.').enumerate() {
        if index >= numbers.len() || component.is_empty() {
            return Err(format!("非法版本约束 `{input}`"));
        }
        if is_wildcard(component) {
            if index == 0 {
                return Err(format!("单独的版本通配符不能带分量或后缀 `{input}`"));
            }
            wildcard = true;
        } else if wildcard {
            return Err(format!("通配符后不能再写数字版本分量 `{input}`"));
        } else {
            numbers[index] = parse_number(Some(component), "版本")?;
            precision += 1;
        }
    }
    if precision != 3 && (pre.is_some() || build.is_some()) {
        return Err(format!("预发布和构建标识需要完整三段版本 `{input}`"));
    }
    let [major, minor, patch] = numbers;
    Ok(PartialVersion {
        version: Version {
            major,
            minor,
            patch,
            pre: parse_prerelease(pre)?,
            build: BuildSuffix::parse(build)?,
        },
        precision,
        wildcard,
    })
}
