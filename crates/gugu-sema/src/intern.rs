use std::collections::{HashMap, hash_map::Entry};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

/// Session 内 intern 的 UTF-8 字符串身份。
///
/// 标识符文本是稀疏键，不能用稠密下标当查找键；`Symbol` 本身是插入序稠密
/// `u32`，供 token payload 与后续 AST 点查。
#[derive(
    Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize,
)]
pub struct Symbol(u32);

impl Symbol {
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// 连续字节池 + 哈希点查的 intern 表（`Arc` 写时复制）。
///
/// 访问模式是词法扫描时独占 intern、构建完成后跨只读前缀共享并按 `Symbol` 点查；
/// `Arc` 包装使已冻结内建模块安装时的克隆退化为 O(1) 引用计数加一，避免深拷贝整张哈希桶表。
#[derive(Clone, Debug, Default)]
struct SymbolInternerInner {
    text: String,
    spans: Vec<(u32, u32)>,
    by_hash: HashMap<u64, SymbolBucket>,
}

/// 单条记录保存在桶内；一个桶有多个索引时才分配列表。
#[derive(Clone, Debug)]
enum SymbolBucket {
    One(u32),
    Many(Vec<u32>),
}

impl SymbolBucket {
    fn indices(&self) -> &[u32] {
        match self {
            Self::One(index) => std::slice::from_ref(index),
            Self::Many(indices) => indices,
        }
    }

    fn push(&mut self, index: u32) {
        match self {
            Self::One(previous) => *self = Self::Many(vec![*previous, index]),
            Self::Many(indices) => indices.push(index),
        }
    }
}

impl SymbolInternerInner {
    fn record_index(&mut self, hash: u64, index: u32) {
        match self.by_hash.entry(hash) {
            Entry::Vacant(entry) => {
                entry.insert(SymbolBucket::One(index));
            }
            Entry::Occupied(mut entry) => entry.get_mut().push(index),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct SymbolInterner {
    inner: Arc<SymbolInternerInner>,
}

impl SymbolInterner {
    pub fn len(&self) -> usize {
        self.inner.spans.len()
    }

    pub fn is_empty(&self) -> bool {
        self.inner.spans.is_empty()
    }

    pub fn intern(&mut self, bytes: &[u8]) -> Symbol {
        self.intern_str(std::str::from_utf8(bytes).expect("intern 只保存 UTF-8"))
    }

    pub fn intern_str(&mut self, text: &str) -> Symbol {
        let bytes = text.as_bytes();
        let hash = hash_bytes(bytes);
        if let Some(symbol) = self.lookup_hashed(bytes, hash) {
            return symbol;
        }
        let inner = Arc::make_mut(&mut self.inner);
        debug_assert!(
            inner.spans.len() < u32::MAX as usize,
            "symbol intern 达到 u32 上界"
        );
        debug_assert!(
            inner
                .text
                .len()
                .checked_add(bytes.len())
                .is_some_and(|end| end <= u32::MAX as usize),
            "intern 字节池达到 u32 上界"
        );
        let index = inner.spans.len() as u32;
        let start = inner.text.len() as u32;
        inner.text.push_str(text);
        inner.spans.push((start, bytes.len() as u32));
        inner.record_index(hash, index);
        Symbol(index)
    }

    pub fn get_str(&self, symbol: Symbol) -> &str {
        self.text_at(symbol.0)
    }

    pub fn lookup_str(&self, text: &str) -> Option<Symbol> {
        self.lookup_hashed(text.as_bytes(), hash_bytes(text.as_bytes()))
    }

    fn lookup_hashed(&self, bytes: &[u8], hash: u64) -> Option<Symbol> {
        match self.inner.by_hash.get(&hash)? {
            SymbolBucket::One(index) => (self.bytes_at(*index) == bytes).then_some(Symbol(*index)),
            SymbolBucket::Many(indices) => indices
                .iter()
                .copied()
                .find(|&index| self.bytes_at(index) == bytes)
                .map(Symbol),
        }
    }

    fn text_at(&self, index: u32) -> &str {
        let (start, len) = self.inner.spans[index as usize];
        let start = start as usize;
        &self.inner.text[start..start + len as usize]
    }

    fn bytes_at(&self, index: u32) -> &[u8] {
        let (start, len) = self.inner.spans[index as usize];
        let start = start as usize;
        // 区间在插入或解码时已经校验；点查只比较完整字节，不需要字符串切片。
        &self.inner.text.as_bytes()[start..start + len as usize]
    }
}

impl serde::Serialize for SymbolInterner {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // 哈希表只服务点查；持久身份按 Symbol 插入顺序编码，避免随机桶序进入 artifact。
        serde::Serialize::serialize(&(&self.inner.text, &self.inner.spans), serializer)
    }
}

impl<'de> serde::Deserialize<'de> for SymbolInterner {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let (text, spans) =
            <(String, Vec<(u32, u32)>) as serde::Deserialize>::deserialize(deserializer)?;
        let by_hash = HashMap::with_capacity(spans.len());
        let mut inner = SymbolInternerInner {
            text,
            spans,
            by_hash,
        };
        let mut expected = 0;
        for index in 0..inner.spans.len() {
            let (start, len) = inner.spans[index];
            let end = start
                .checked_add(len)
                .ok_or_else(|| serde::de::Error::custom("符号区间溢出"))?;
            let value = inner
                .text
                .get(start as usize..end as usize)
                .filter(|_| start == expected)
                .ok_or_else(|| serde::de::Error::custom("符号区间不是连续 UTF-8 文本"))?;
            let hash = hash_bytes(value.as_bytes());
            let duplicate = inner.by_hash.get(&hash).is_some_and(|bucket| {
                bucket.indices().iter().any(|&other| {
                    let (s, l) = inner.spans[other as usize];
                    &inner.text.as_bytes()[s as usize..s as usize + l as usize] == value.as_bytes()
                })
            });
            if duplicate {
                return Err(serde::de::Error::custom("符号表含重复文本"));
            }
            let index = u32::try_from(index).map_err(serde::de::Error::custom)?;
            inner.record_index(hash, index);
            expected = end;
        }
        if expected as usize != inner.text.len() {
            return Err(serde::de::Error::custom("符号表含未引用文本"));
        }
        Ok(Self {
            inner: Arc::new(inner),
        })
    }
}

fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symbol_bucket_keeps_indices_in_insertion_order() {
        let mut bucket = SymbolBucket::One(2);
        assert_eq!(bucket.indices(), &[2]);
        bucket.push(6);
        bucket.push(9);
        assert_eq!(bucket.indices(), &[2, 6, 9]);
    }

    #[test]
    fn symbol_interner_preserves_shared_hits_and_cached_text_and_spans() {
        let mut interner = SymbolInterner::default();
        assert_eq!(interner.intern_str("name"), Symbol(0));
        assert_eq!(interner.intern_str(""), Symbol(1));
        assert_eq!(interner.intern_str("茶🍊"), Symbol(2));
        assert_eq!(interner.intern_str("Name"), Symbol(3));
        let snapshot = interner.clone();
        assert_eq!(interner.intern(b"name"), Symbol(0));
        assert_eq!(interner.intern_str("name"), Symbol(0));
        assert!(Arc::ptr_eq(&snapshot.inner, &interner.inner));

        assert_eq!(interner.intern_str("local"), Symbol(4));
        assert_eq!(snapshot.lookup_str("local"), None);
        let archived = r#"["name茶🍊Name",[[0,4],[4,0],[4,7],[11,4]]]"#;
        assert_eq!(serde_json::to_string(&snapshot).unwrap(), archived);
        let restored: SymbolInterner = serde_json::from_str(archived).unwrap();
        for (index, text) in ["name", "", "茶🍊", "Name"].into_iter().enumerate() {
            let symbol = Symbol(index as u32);
            assert_eq!(restored.lookup_str(text), Some(symbol));
            assert_eq!(restored.get_str(symbol), text);
        }
    }
}
