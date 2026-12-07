use std::collections::HashMap;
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
    by_hash: HashMap<u64, Vec<u32>>,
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
        let text = std::str::from_utf8(bytes).expect("intern 只保存 UTF-8");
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
        inner.by_hash.entry(hash).or_default().push(index);
        Symbol(index)
    }

    pub fn intern_str(&mut self, text: &str) -> Symbol {
        self.intern(text.as_bytes())
    }

    pub fn get_str(&self, symbol: Symbol) -> &str {
        self.text_at(symbol.0)
    }

    pub fn lookup_str(&self, text: &str) -> Option<Symbol> {
        self.lookup_hashed(text.as_bytes(), hash_bytes(text.as_bytes()))
    }

    fn lookup_hashed(&self, bytes: &[u8], hash: u64) -> Option<Symbol> {
        self.inner
            .by_hash
            .get(&hash)?
            .iter()
            .copied()
            .find(|&index| self.bytes_at(index) == bytes)
            .map(Symbol)
    }

    fn text_at(&self, index: u32) -> &str {
        let (start, len) = self.inner.spans[index as usize];
        let start = start as usize;
        &self.inner.text[start..start + len as usize]
    }

    fn bytes_at(&self, index: u32) -> &[u8] {
        self.text_at(index).as_bytes()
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
                bucket.iter().any(|&other| {
                    let (s, l) = inner.spans[other as usize];
                    &inner.text.as_bytes()[s as usize..s as usize + l as usize] == value.as_bytes()
                })
            });
            if duplicate {
                return Err(serde::de::Error::custom("符号表含重复文本"));
            }
            let index = u32::try_from(index).map_err(serde::de::Error::custom)?;
            inner.by_hash.entry(hash).or_default().push(index);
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
