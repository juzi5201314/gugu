use std::{
    cmp::Ordering,
    collections::BTreeMap,
    fmt,
    path::{Component, Path, PathBuf},
    sync::{Arc, OnceLock},
};

/// 单个源码文件允许的最大字节数（不含终止符）。
pub const MAX_SOURCE_BYTES: usize = u32::MAX as usize;

/// 编译 action 中的稳定源码文件编号。
#[derive(
    Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize,
)]
pub struct SourceFileId(u32);

impl SourceFileId {
    /// 从稠密编号构造文件 ID。
    pub const fn new(index: u32) -> Self {
        Self(index)
    }

    /// 返回文件 ID 的稠密下标。
    pub const fn index(self) -> usize {
        self.0 as usize
    }

    /// 返回文件 ID 的原始整数。
    pub const fn as_u32(self) -> u32 {
        self.0
    }
}

/// 源码宏展开记录的稳定 action 内编号。
#[derive(
    Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize,
)]
pub struct ExpansionId(u32);

impl ExpansionId {
    /// 根源码的展开 ID。
    pub const ROOT: Self = Self(0);

    /// 从稠密编号构造展开 ID。
    pub const fn new(index: u32) -> Self {
        Self(index)
    }

    /// 返回展开 ID 的稠密下标。
    pub const fn index(self) -> usize {
        self.0 as usize
    }

    /// 返回展开 ID 的原始整数。
    pub const fn as_u32(self) -> u32 {
        self.0
    }
}

/// 进程内唯一源码表身份，用于拒绝跨表混用的 span。
///
/// 每个非空源码表由 `SourceMap::new` 分配唯一编号；`0` 表示未绑定表的
/// 独立 span（如 `SourceSnapshot::span` 与透传诊断），这类 span 不能注册展开。
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    Eq,
    Hash,
    Ord,
    PartialEq,
    PartialOrd,
    serde::Serialize,
    serde::Deserialize,
)]
pub struct SourceTableId(u64);

impl SourceTableId {
    /// 未绑定任何源码表的 span 身份。
    pub const UNBOUND: Self = Self(0);

    /// 按源码表内容派生身份。
    ///
    /// 身份必须由内容决定，而不是进程历史：同一份源码表在任何会话、任何编译顺序下都得到同一
    /// 编号。`Span` 的规范编码与跨会话 span 校验都读这个编号，用进程内计数器会让等价的两份
    /// 源码表互不相等，缓存命中与重新执行就再也对不上。
    ///
    /// 身份在源码表建立时定死，之后不随追加的生成快照或展开记录改变：span 校验要求同一个
    /// 编译里的所有 span 共享一个身份，中途换号会把先前的 span 判成外来 span。
    pub fn from_content(snapshots: &[SourceSnapshot]) -> Self {
        let mut hash = blake3::Hasher::new_derive_key("gugu-source-table-v1");
        hash.update(&(snapshots.len() as u64).to_le_bytes());
        for snapshot in snapshots {
            let path = snapshot.logical_path();
            hash.update(&(path.len() as u64).to_le_bytes());
            hash.update(path.as_bytes());
            hash.update(&snapshot.content_hash());
        }
        let digest = hash.finalize();
        let mut bytes = [0u8; 8];
        bytes.copy_from_slice(&digest.as_bytes()[..8]);
        // 0 是 `UNBOUND`，内容身份避开它。
        Self(u64::from_le_bytes(bytes) | 1)
    }

    /// 返回源码表身份编号。
    pub const fn as_u64(self) -> u64 {
        self.0
    }
}

/// 源码宏可以插入的语法片段位置。
#[derive(
    Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize,
)]
pub enum SourceSlot {
    /// 模块 item 列表。
    Item,
    /// 块语句列表。
    Statement,
    /// 表达式位置。
    Expression,
    /// 类型位置。
    Type,
    /// 模式位置。
    Pattern,
}

impl fmt::Display for SourceSlot {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::Item => "item",
            Self::Statement => "statement",
            Self::Expression => "expression",
            Self::Type => "type",
            Self::Pattern => "pattern",
        };
        formatter.write_str(name)
    }
}

/// 源码快照或逻辑路径校验失败。
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SourceError {
    /// 源文件超过 `u32` 字节范围。
    TooLarge {
        /// 逻辑路径。
        path: String,
    },
    /// 源文件不是合法 UTF-8。
    InvalidUtf8 {
        /// 逻辑路径。
        path: String,
        /// 首个非法字节偏移。
        offset: u32,
        /// 合法前缀结束处的行号与 Unicode 标量列号。
        position: LineColumn,
    },
    /// 源文件含有 UTF-8 BOM。
    Bom {
        /// 逻辑路径。
        path: String,
    },
    /// 逻辑路径不是 package-relative UTF-8 路径。
    InvalidPath {
        /// 原始路径文本。
        path: String,
    },
}

impl fmt::Display for SourceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge { path } => write!(formatter, "源文件 `{path}` 超过 u32 字节范围"),
            Self::InvalidUtf8 { path, offset, .. } => {
                write!(formatter, "源文件 `{path}` 含有非法 UTF-8（字节 {offset}）")
            }
            Self::Bom { path } => write!(formatter, "源文件 `{path}` 不能包含 UTF-8 BOM"),
            Self::InvalidPath { path } => {
                write!(
                    formatter,
                    "源码逻辑路径 `{path}` 不是合法的 package-relative 路径"
                )
            }
        }
    }
}

impl std::error::Error for SourceError {}

impl SourceError {
    pub(crate) fn span(&self) -> Span {
        match self {
            Self::InvalidUtf8 {
                path,
                offset,
                position,
            } => Span {
                line: position.line,
                column: position.column,
                ..Span::detached(Path::new(path), *offset as usize, *offset as usize)
            },
            Self::TooLarge { path } | Self::Bom { path } | Self::InvalidPath { path } => {
                Span::detached(Path::new(path), 0, 0)
            }
        }
    }
}

/// UTF-8 源码中的一行一列位置，均从 1 开始。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LineColumn {
    /// 行号。
    pub line: u32,
    /// 按该行 Unicode 标量计的列号。
    pub column: u32,
}

#[derive(Debug, Eq, PartialEq)]
struct SourceSnapshotData {
    logical_path: String,
    path: Arc<PathBuf>,
    content: String,
    content_hash: [u8; 32],
    line_starts: Vec<u32>,
    ascii_lines: Vec<u64>,
    column_checkpoints: Vec<ColumnCheckpoint>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ColumnCheckpoint {
    offset: u32,
    column: u32,
}

const COLUMN_CHECKPOINT_INTERVAL: usize = 32;

/// 固定一次编译可见的 UTF-8 源码字节和逻辑路径。
///
/// 内部以 `Arc` 共享不可变快照数据，使内建源码前缀跨会话安装时零拷贝克隆。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SourceSnapshot {
    data: Arc<SourceSnapshotData>,
}

impl SourceSnapshot {
    /// 从借用的 UTF-8 字节创建独立源码快照。
    pub fn from_bytes(
        path: impl AsRef<Path>,
        bytes: impl AsRef<[u8]>,
    ) -> Result<Self, SourceError> {
        let bytes = bytes.as_ref();
        let logical_path = checked_source_path(path.as_ref(), bytes)?;
        match std::str::from_utf8(bytes) {
            Ok(content) => Ok(Self::from_validated(logical_path, content.to_owned())),
            Err(error) => Err(invalid_utf8(logical_path, bytes, error.valid_up_to())),
        }
    }

    /// 从已经读入的文件创建源码快照，成功时接管原缓冲区。
    pub fn from_owned_bytes(path: impl AsRef<Path>, bytes: Vec<u8>) -> Result<Self, SourceError> {
        let logical_path = checked_source_path(path.as_ref(), &bytes)?;
        match String::from_utf8(bytes) {
            Ok(content) => Ok(Self::from_validated(logical_path, content)),
            Err(error) => Err(invalid_utf8(
                logical_path,
                error.as_bytes(),
                error.utf8_error().valid_up_to(),
            )),
        }
    }

    /// 从借用的 UTF-8 文本创建独立源码快照。
    pub fn from_str(path: impl AsRef<Path>, source: &str) -> Result<Self, SourceError> {
        let logical_path = checked_source_path(path.as_ref(), source.as_bytes())?;
        Ok(Self::from_validated(logical_path, source.to_owned()))
    }

    /// 接管调用方给出的 UTF-8 文本，无需再次解码或复制正文。
    pub fn from_string(path: impl AsRef<Path>, source: String) -> Result<Self, SourceError> {
        let logical_path = checked_source_path(path.as_ref(), source.as_bytes())?;
        Ok(Self::from_validated(logical_path, source))
    }

    fn from_validated(logical_path: String, content: String) -> Self {
        let (line_starts, ascii_lines, column_checkpoints) = build_line_index(&content);
        Self {
            data: Arc::new(SourceSnapshotData {
                path: Arc::new(PathBuf::from(&logical_path)),
                logical_path,
                content_hash: *blake3::hash(content.as_bytes()).as_bytes(),
                content,
                line_starts,
                ascii_lines,
                column_checkpoints,
            }),
        }
    }

    /// 返回 package-relative 的规范逻辑路径。
    pub fn logical_path(&self) -> &str {
        &self.data.logical_path
    }

    /// 返回逻辑路径的 `Path` 视图。
    pub fn path(&self) -> &Path {
        self.data.path.as_path()
    }

    /// 返回不可变源码文本。
    pub fn content(&self) -> &str {
        &self.data.content
    }

    /// 返回源码原始字节。
    pub fn bytes(&self) -> &[u8] {
        self.data.content.as_bytes()
    }

    /// 返回 BLAKE3-256 内容摘要。
    pub fn content_hash(&self) -> [u8; 32] {
        self.data.content_hash
    }

    /// 返回按 UTF-8 字节排列的规范行首表。
    pub fn line_starts(&self) -> &[u32] {
        &self.data.line_starts
    }

    /// 把半开字节偏移映射为 1-based 行列。
    pub fn line_column(&self, offset: usize) -> Result<LineColumn, SpanError> {
        let content = self.content();
        if offset > content.len() {
            return Err(SpanError::OutOfBounds {
                path: self.data.logical_path.clone(),
                start: checked_u32(offset),
                end: checked_u32(offset),
                length: checked_u32(content.len()),
            });
        }
        let line = self
            .data
            .line_starts
            .partition_point(|&start| start as usize <= offset)
            - 1;
        let line_start = self.data.line_starts[line] as usize;
        // ASCII 行的字节数就是 Unicode 标量数。非 ASCII 长行使用稀疏检查点，
        // 避免每次从行首重复扫描整段前缀。
        if offset != line_start && !content.is_char_boundary(offset) {
            return Err(SpanError::OutOfBounds {
                path: self.data.logical_path.clone(),
                start: checked_u32(offset),
                end: checked_u32(offset),
                length: checked_u32(content.len()),
            });
        }
        let line_is_ascii = self.data.ascii_lines[line / 64] & (1 << (line % 64)) != 0;
        let column = if line_is_ascii {
            offset - line_start
        } else {
            let checkpoint_index = self
                .data
                .column_checkpoints
                .partition_point(|checkpoint| checkpoint.offset as usize <= offset)
                - 1;
            let checkpoint = self.data.column_checkpoints[checkpoint_index];
            debug_assert!(checkpoint.offset as usize >= line_start);
            let scanned_columns = content[checkpoint.offset as usize..offset].chars().count();
            // CRLF 中间的边界仍属于前一行，并额外计入 CR。
            debug_assert!(scanned_columns <= COLUMN_CHECKPOINT_INTERVAL + 1);
            checkpoint.column as usize + scanned_columns
        };
        Ok(LineColumn {
            line: checked_u32(line + 1),
            column: checked_u32(column + 1),
        })
    }

    /// 创建属于根源码的半开 span。
    pub fn span(&self, file: SourceFileId, start: usize, end: usize) -> Result<Span, SpanError> {
        Span::from_snapshot(
            file,
            SourceTableId::UNBOUND,
            self,
            start,
            end,
            ExpansionId::ROOT,
        )
    }
}

/// 源码范围的校验错误。
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SpanError {
    /// span 不是合法的半开范围。
    OutOfBounds {
        /// 逻辑路径。
        path: String,
        /// 起点。
        start: u32,
        /// 终点。
        end: u32,
        /// 源文件字节长度。
        length: u32,
    },
    /// 引用的文件 ID 不属于当前源码表。
    UnknownFile(SourceFileId),
    /// 引用的展开 ID 不属于当前源码表。
    UnknownExpansion(ExpansionId),
}

impl fmt::Display for SpanError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OutOfBounds {
                path,
                start,
                end,
                length,
            } => write!(
                formatter,
                "span `{path}` [{start}, {end}) 超出 {length} 字节源码范围"
            ),
            Self::UnknownFile(file) => write!(formatter, "未知源码文件 ID {}", file.as_u32()),
            Self::UnknownExpansion(expansion) => {
                write!(formatter, "未知源码展开 ID {}", expansion.as_u32())
            }
        }
    }
}

impl std::error::Error for SpanError {}

/// 一个带源码身份和展开上下文的半开字节范围。
///
/// `file`、`start`、`end`、`expansion` 是跨会话可沿用的位置身份；`table` 只是本次会话里
/// 「这个 span 来自哪张源码表」的内存标记，用于宏展开注册时拒绝外来 span。它不进规范编码：
/// 物化表、query 缓存与诊断都要能被另一会话逐字节重建，会话局部编号进了摘要就再也对不上。
/// 反序列化得到的 span 没有表身份（`UNBOUND`），跨表校验按「未知」放过，其余位置校验照旧。
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Span {
    file: SourceFileId,
    #[serde(skip)]
    table: SourceTableId,
    #[serde(with = "arc_path_serde")]
    path: Arc<PathBuf>,
    start: u32,
    end: u32,
    expansion: ExpansionId,
    line: u32,
    column: u32,
}

fn empty_path() -> Arc<PathBuf> {
    static EMPTY_PATH: OnceLock<Arc<PathBuf>> = OnceLock::new();
    Arc::clone(EMPTY_PATH.get_or_init(|| Arc::new(PathBuf::new())))
}

impl Span {
    /// 从持久位置建立未绑定占位值，不分配路径；使用前必须经 `SourceMap::restore_span`
    /// 校验文件、范围与展开编号，并从已核对身份的源码表恢复路径和行列。
    pub fn from_persistent(
        file: SourceFileId,
        start: u32,
        end: u32,
        expansion: ExpansionId,
    ) -> Self {
        Self {
            file,
            table: SourceTableId::UNBOUND,
            path: empty_path(),
            start,
            end,
            expansion,
            line: 0,
            column: 0,
        }
    }

    fn from_snapshot(
        file: SourceFileId,
        table: SourceTableId,
        snapshot: &SourceSnapshot,
        start: usize,
        end: usize,
        expansion: ExpansionId,
    ) -> Result<Self, SpanError> {
        if start > end || end > snapshot.data.content.len() {
            return Err(SpanError::OutOfBounds {
                path: snapshot.data.logical_path.clone(),
                start: checked_u32(start),
                end: checked_u32(end),
                length: checked_u32(snapshot.data.content.len()),
            });
        }
        // span 端点必须落在字符边界：字节偏移不得把多字节标量切开。
        if !snapshot.data.content.is_char_boundary(start)
            || !snapshot.data.content.is_char_boundary(end)
        {
            return Err(SpanError::OutOfBounds {
                path: snapshot.data.logical_path.clone(),
                start: checked_u32(start),
                end: checked_u32(end),
                length: checked_u32(snapshot.data.content.len()),
            });
        }
        let position = snapshot.line_column(start)?;
        Ok(Self {
            file,
            table,
            path: Arc::clone(&snapshot.data.path),
            start: checked_u32(start),
            end: checked_u32(end),
            expansion,
            line: position.line,
            column: position.column,
        })
    }

    pub fn detached(path: &Path, start: usize, end: usize) -> Self {
        Self {
            file: SourceFileId::new(0),
            table: SourceTableId::UNBOUND,
            path: Arc::new(path.to_path_buf()),
            start: checked_u32(start),
            end: checked_u32(end),
            expansion: ExpansionId::ROOT,
            line: 1,
            column: checked_u32(start.saturating_add(1)),
        }
    }

    /// 返回源码文件 ID。
    pub fn file(&self) -> SourceFileId {
        self.file
    }

    /// 返回该 span 所属的源码表身份。
    pub fn table(&self) -> SourceTableId {
        self.table
    }

    /// 仅更新已校验 span 的会话源码表身份。
    ///
    /// 前置条件：调用方已确认该 span 先前通过与当前 `SourceMap` 内容一致的源码快照完成了
    /// 越界、UTF-8 字符边界、展开归属校验与路径/行列恢复。
    #[inline]
    pub fn rebind_table(&mut self, table: SourceTableId) {
        self.table = table;
    }

    /// 返回该范围所属的逻辑源码路径。
    pub fn path(&self) -> &Path {
        self.path.as_path()
    }

    /// 返回半开字节范围的起点。
    pub fn start(&self) -> u32 {
        self.start
    }

    /// 返回半开字节范围的终点。
    pub fn end(&self) -> u32 {
        self.end
    }

    /// 同一源码与展开上下文中的范围包含；不同生成文件的字节偏移不能互相覆盖。
    pub fn contains(&self, other: &Self) -> bool {
        self.file == other.file
            && self.expansion == other.expansion
            && self.start <= other.start
            && self.end >= other.end
    }

    /// 返回源码宏展开上下文。
    pub fn expansion(&self) -> ExpansionId {
        self.expansion
    }

    /// 返回 1-based 行号。
    pub fn line(&self) -> u32 {
        self.line
    }

    /// 返回 1-based Unicode scalar 列号。
    pub fn column(&self) -> u32 {
        self.column
    }
}

/// 注册源码宏展开时使用的输入。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExpansionInput {
    /// 父展开记录。
    pub parent: ExpansionId,
    /// 宏调用位置。
    pub macro_call: Span,
    /// 宏定义位置。
    pub macro_definition: Span,
    /// 生成源码所在文件。
    pub generated_source: SourceFileId,
    /// 生成片段类别。
    pub fragment_kind: SourceSlot,
    /// 展开轮次。
    pub round: u32,
    /// 同一调用中的生成片段顺序。
    pub fragment_order: u32,
}

/// 一次成功源码宏展开的不可变记录。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExpansionRecord {
    id: ExpansionId,
    parent: ExpansionId,
    macro_call: Span,
    macro_definition: Span,
    generated_source: SourceFileId,
    fragment_kind: SourceSlot,
    source_hash: [u8; 32],
}

impl ExpansionRecord {
    /// 返回展开 ID。
    pub fn id(&self) -> ExpansionId {
        self.id
    }

    /// 返回父展开 ID。
    pub fn parent(&self) -> ExpansionId {
        self.parent
    }

    /// 返回宏调用位置。
    pub fn macro_call(&self) -> &Span {
        &self.macro_call
    }

    /// 返回宏定义位置。
    pub fn macro_definition(&self) -> &Span {
        &self.macro_definition
    }

    /// 返回生成源码文件 ID。
    pub fn generated_source(&self) -> SourceFileId {
        self.generated_source
    }

    /// 返回生成片段类别。
    pub fn fragment_kind(&self) -> SourceSlot {
        self.fragment_kind
    }

    /// 返回生成源码 BLAKE3-256 摘要。
    pub fn source_hash(&self) -> [u8; 32] {
        self.source_hash
    }
}

/// 一个编译 action 的稳定源码与展开表。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SourceMap {
    table: SourceTableId,
    snapshots: Vec<SourceSnapshot>,
    /// 原始快照按逻辑路径排序；生成快照按注册顺序追加。
    /// 逻辑路径到文件 ID 的稳定索引，覆盖两段快照。
    path_index: BTreeMap<String, u32>,
    expansions: Vec<ExpansionRecord>,
}

impl SourceMap {
    /// 按规范逻辑路径排序并建立稠密文件 ID。
    pub fn new(mut snapshots: Vec<SourceSnapshot>) -> Result<Self, SourceMapError> {
        snapshots.sort_by(|left, right| left.data.logical_path.cmp(&right.data.logical_path));
        for pair in snapshots.windows(2) {
            if pair[0].data.logical_path == pair[1].data.logical_path {
                return Err(SourceMapError::DuplicatePath(
                    pair[0].data.logical_path.clone(),
                ));
            }
        }
        let path_index = Self::index_paths(&snapshots);
        Ok(Self {
            table: SourceTableId::from_content(&snapshots),
            snapshots,
            path_index,
            expansions: Vec::new(),
        })
    }

    /// 返回空源码表。
    pub fn empty() -> Self {
        Self::default()
    }

    /// 返回该源码表的内容身份。
    pub fn table(&self) -> SourceTableId {
        self.table
    }

    /// 返回按稳定文件 ID 排列的原始源码快照。
    pub fn snapshots(&self) -> &[SourceSnapshot] {
        &self.snapshots
    }

    /// 暂存尚未解析的原始源码，保留会话身份，供内建展开前缀先行安装。
    pub fn take_unexpanded_snapshots(&mut self) -> Vec<SourceSnapshot> {
        assert!(self.expansions.is_empty(), "已有展开记录时不得重排源码编号");
        self.path_index.clear();
        std::mem::take(&mut self.snapshots)
    }

    /// 追加一个源码宏生成的源码快照；文件 ID 按追加顺序稳定分配。
    pub fn push_snapshot(
        &mut self,
        snapshot: SourceSnapshot,
    ) -> Result<SourceFileId, SourceMapError> {
        if self.path_index.contains_key(snapshot.logical_path()) {
            return Err(SourceMapError::DuplicatePath(
                snapshot.logical_path().to_owned(),
            ));
        }
        let index = self.snapshots.len();
        if index > u32::MAX as usize {
            return Err(SourceMapError::UnknownFile(SourceFileId::new(u32::MAX)));
        }
        self.path_index
            .insert(snapshot.logical_path().to_owned(), index as u32);
        self.snapshots.push(snapshot);
        Ok(SourceFileId::new(index as u32))
    }

    fn index_paths(snapshots: &[SourceSnapshot]) -> BTreeMap<String, u32> {
        checked_u32(snapshots.len());
        snapshots
            .iter()
            .enumerate()
            .map(|(index, snapshot)| (snapshot.data.logical_path.clone(), index as u32))
            .collect()
    }

    /// 把内建源装到文件 ID 前缀，用户快照按逻辑路径排序追加在后。
    ///
    /// 编号前缀是内建块身份的一部分：物化表的每个下标都以「内建块占 [0, N)」为前提，
    /// 用户模块只能落在前缀之后。调用方负责给出「已物化的源在前、未物化的内建源在后」的
    /// manifest 顺序（探针源这类未物化内建源会让前缀不是全局升序），这里只钉住两条硬约束：
    /// 前缀内部没有重复逻辑路径，用户快照与内建源不同名。拒绝前缀不改变原表。
    pub fn prepend_builtin_prefix(
        &mut self,
        prefix: impl IntoIterator<Item = SourceSnapshot>,
    ) -> Result<(), SourceMapError> {
        let mut combined: Vec<SourceSnapshot> = prefix.into_iter().collect();
        let mut paths: Vec<&str> = combined.iter().map(SourceSnapshot::logical_path).collect();
        paths.sort_unstable();
        if let Some(pair) = paths.windows(2).find(|pair| pair[0] == pair[1]) {
            return Err(SourceMapError::DuplicatePath(pair[0].to_owned()));
        }
        // new 和 push_snapshot 已保证用户路径唯一。按索引的有序键检查重名，
        // 无需在可能返回错误时取走或重排当前会话的快照。
        if let Some(duplicate) = self
            .path_index
            .keys()
            .find(|path| paths.binary_search(&path.as_str()).is_ok())
        {
            return Err(SourceMapError::DuplicatePath(duplicate.clone()));
        }
        let prefix_len = combined.len();
        if prefix_len
            .checked_add(self.snapshots.len())
            .is_none_or(|count| count > u32::MAX as usize)
        {
            return Err(SourceMapError::UnknownFile(SourceFileId::new(u32::MAX)));
        }

        combined.append(&mut self.snapshots);
        combined[prefix_len..].sort_by(|a, b| a.data.logical_path.cmp(&b.data.logical_path));
        self.path_index = Self::index_paths(&combined);
        self.snapshots = combined;
        Ok(())
    }

    /// 按逻辑路径查找稳定文件 ID。
    pub fn file_id(&self, logical_path: &str) -> Option<SourceFileId> {
        self.path_index
            .get(logical_path)
            .map(|&index| SourceFileId::new(index))
    }

    /// 按稳定文件 ID 取得源码快照。
    pub fn snapshot(&self, file: SourceFileId) -> Option<&SourceSnapshot> {
        self.snapshots.get(file.index())
    }

    /// 创建带当前源码表身份的 span。
    pub fn span(
        &self,
        file: SourceFileId,
        start: usize,
        end: usize,
        expansion: ExpansionId,
    ) -> Result<Span, SpanError> {
        let snapshot = self.snapshot(file).ok_or(SpanError::UnknownFile(file))?;
        if expansion != ExpansionId::ROOT && expansion.index() > self.expansions.len() {
            return Err(SpanError::UnknownExpansion(expansion));
        }
        Span::from_snapshot(file, self.table, snapshot, start, end, expansion)
    }

    /// 校验持久位置并重建完整 Span；调用方须先核对源码表的路径与内容身份。
    pub fn restore_span(&self, span: &Span) -> Result<Span, SpanError> {
        self.span(
            span.file,
            span.start as usize,
            span.end as usize,
            span.expansion,
        )
    }

    /// 注册一个成功的源码宏展开。
    pub fn register_expansion(
        &mut self,
        input: ExpansionInput,
    ) -> Result<ExpansionId, SourceMapError> {
        self.validate_expansion(&input)?;
        let id = ExpansionId::new(checked_u32(self.expansions.len() + 1));
        let source_hash = self
            .snapshot(input.generated_source)
            .expect("validated generated source")
            .content_hash();
        self.expansions.push(ExpansionRecord {
            id,
            parent: input.parent,
            macro_call: input.macro_call,
            macro_definition: input.macro_definition,
            generated_source: input.generated_source,
            fragment_kind: input.fragment_kind,
            source_hash,
        });
        Ok(id)
    }

    /// 按调用位置、轮次和片段顺序稳定注册多个展开。失败时不保留本批记录。
    pub fn register_expansions(
        &mut self,
        mut inputs: Vec<ExpansionInput>,
    ) -> Result<Vec<ExpansionId>, SourceMapError> {
        inputs.sort_by(expansion_input_order);
        // 同一批中后面的片段可以引用先前登记的父展开，不能只对原表预检。
        let first = self.expansions.len();
        let result: Result<Vec<_>, _> = inputs
            .into_iter()
            .map(|input| self.register_expansion(input))
            .collect();
        if result.is_err() {
            self.expansions.truncate(first);
        }
        result
    }

    /// 返回所有成功展开记录。
    pub fn expansions(&self) -> &[ExpansionRecord] {
        &self.expansions
    }

    /// 从本表已登记的范围沿展开链回到宿主源码；普通范围原样返回。
    pub fn outermost_call<'a>(&'a self, span: &'a Span) -> &'a Span {
        let mut origin = span;
        while origin.expansion() != ExpansionId::ROOT {
            origin = self.expansions[origin.expansion().index() - 1].macro_call();
        }
        origin
    }

    fn validate_expansion(&self, input: &ExpansionInput) -> Result<(), SourceMapError> {
        if input.parent != ExpansionId::ROOT && input.parent.index() > self.expansions.len() {
            return Err(SourceMapError::UnknownExpansion(input.parent));
        }
        self.validate_span(&input.macro_call)?;
        self.validate_span(&input.macro_definition)?;
        if self.snapshot(input.generated_source).is_none() {
            return Err(SourceMapError::UnknownFile(input.generated_source));
        }
        Ok(())
    }

    fn validate_span(&self, span: &Span) -> Result<(), SourceMapError> {
        // 反序列化来的 span 没有表身份：位置身份仍然校验，跨表只对内存中的 span 生效。
        if span.table != SourceTableId::UNBOUND && span.table != self.table {
            return Err(SourceMapError::ForeignSpan);
        }
        if self.snapshot(span.file).is_none() {
            return Err(SourceMapError::UnknownFile(span.file));
        }
        if span.expansion != ExpansionId::ROOT && span.expansion.index() > self.expansions.len() {
            return Err(SourceMapError::UnknownExpansion(span.expansion));
        }
        Ok(())
    }
}

/// 源码表构建或展开注册失败。
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SourceMapError {
    /// 多个快照使用同一逻辑路径。
    DuplicatePath(String),
    /// 引用未知文件。
    UnknownFile(SourceFileId),
    /// 引用未知展开。
    UnknownExpansion(ExpansionId),
    /// 引用的 span 不属于当前源码表。
    ForeignSpan,
}

impl fmt::Display for SourceMapError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicatePath(path) => write!(formatter, "源码逻辑路径 `{path}` 重复"),
            Self::UnknownFile(file) => write!(formatter, "未知源码文件 ID {}", file.as_u32()),
            Self::UnknownExpansion(expansion) => {
                write!(formatter, "未知源码展开 ID {}", expansion.as_u32())
            }
            Self::ForeignSpan => formatter.write_str("span 不属于当前源码表"),
        }
    }
}

impl std::error::Error for SourceMapError {}

/// target 入口对应的模块目录。文件入口 `a.gg` 对应 `a/`，目录入口使用父目录。
pub fn target_module_directory(entry: &Path) -> PathBuf {
    if entry
        .file_name()
        .is_some_and(|name| name == "main.gg" || name == "mod.gg")
    {
        entry.parent().expect("入口有父目录").to_path_buf()
    } else {
        entry.with_extension("")
    }
}

/// 测试或基准的入口文件及其专属模块，按逻辑路径组件而非字符串前缀匹配。
pub fn target_owns_module(entry: &str, path: &str) -> bool {
    path == entry || Path::new(path).starts_with(target_module_directory(Path::new(entry)))
}

/// 检查 ASCII Windows 盘符前缀，不依赖当前宿主的路径解析规则。
pub fn has_windows_drive_prefix(path: &str) -> bool {
    matches!(path.as_bytes(), [drive, b':', ..] if drive.is_ascii_alphabetic())
}

/// 把 package-relative 路径规范化为 `/` 分隔、不含 `.` 与 `..` 的逻辑路径。
pub fn normalize_logical_path(path: &Path) -> Result<String, SourceError> {
    let original = path.to_string_lossy().into_owned();
    if path.as_os_str().is_empty() || (!cfg!(windows) && original.contains('\\')) {
        return Err(SourceError::InvalidPath { path: original });
    }
    let mut components: Vec<&str> = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(value) => {
                let value = value.to_str().ok_or_else(|| SourceError::InvalidPath {
                    path: original.clone(),
                })?;
                if value.is_empty() || (components.is_empty() && has_windows_drive_prefix(value)) {
                    return Err(SourceError::InvalidPath {
                        path: original.clone(),
                    });
                }
                components.push(value);
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if components.pop().is_none() {
                    return Err(SourceError::InvalidPath { path: original });
                }
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(SourceError::InvalidPath { path: original });
            }
        }
    }
    if components.is_empty() {
        return Err(SourceError::InvalidPath { path: original });
    }
    Ok(components.join("/"))
}

fn checked_source_path(path: &Path, bytes: &[u8]) -> Result<String, SourceError> {
    let path = normalize_logical_path(path)?;
    if bytes.len() > MAX_SOURCE_BYTES {
        return Err(SourceError::TooLarge { path });
    }
    if bytes.starts_with(b"\xef\xbb\xbf") {
        return Err(SourceError::Bom { path });
    }
    Ok(path)
}

fn invalid_utf8(path: String, bytes: &[u8], offset: usize) -> SourceError {
    SourceError::InvalidUtf8 {
        path,
        offset: checked_u32(offset),
        position: valid_prefix_end(&bytes[..offset]),
    }
}

/// 不含行尾字节的物理行范围，保留空文件的首行和换行后的空行。
fn line_ranges(bytes: &[u8]) -> impl Iterator<Item = (usize, usize)> {
    let mut next = Some(0);
    std::iter::from_fn(move || {
        let line_start = next?;
        let mut line_end = line_start;
        while line_end < bytes.len() && !matches!(bytes[line_end], b'\r' | b'\n') {
            line_end += 1;
        }
        next = bytes.get(line_end).map(|&ending| {
            let crlf = ending == b'\r' && bytes.get(line_end + 1) == Some(&b'\n');
            line_end + 1 + usize::from(crlf)
        });
        Some((line_start, line_end))
    })
}

/// 快照创建失败时只求合法前缀的末尾位置，不复制源码或分配整份行索引。
fn valid_prefix_end(bytes: &[u8]) -> LineColumn {
    let (line, (start, end)) = line_ranges(bytes)
        .enumerate()
        .last()
        .expect("空文件也有首行");
    let tail = std::str::from_utf8(&bytes[start..end]).expect("已验证的 UTF-8 前缀");
    LineColumn {
        line: checked_u32(line + 1),
        column: checked_u32(tail.chars().count() + 1),
    }
}

fn build_line_index(content: &str) -> (Vec<u32>, Vec<u64>, Vec<ColumnCheckpoint>) {
    let bytes = content.as_bytes();
    let mut starts = Vec::with_capacity(bytes.len().min(128));
    let mut ascii_lines = Vec::new();
    let mut column_checkpoints = Vec::new();
    for (line_index, (line_start, line_end)) in line_ranges(bytes).enumerate() {
        starts.push(checked_u32(line_start));
        if line_index % 64 == 0 {
            ascii_lines.push(0);
        }
        let line = &content[line_start..line_end];
        if line.is_ascii() {
            ascii_lines[line_index / 64] |= 1 << (line_index % 64);
        } else {
            column_checkpoints.push(ColumnCheckpoint {
                offset: checked_u32(line_start),
                column: 0,
            });
            for (column, (offset, _)) in line.char_indices().enumerate() {
                if column != 0 && column % COLUMN_CHECKPOINT_INTERVAL == 0 {
                    column_checkpoints.push(ColumnCheckpoint {
                        offset: checked_u32(line_start + offset),
                        column: checked_u32(column),
                    });
                }
            }
        }
    }
    (starts, ascii_lines, column_checkpoints)
}

mod arc_path_serde {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::{path::PathBuf, sync::Arc};

    pub(super) fn serialize<S>(path: &Arc<PathBuf>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        path.as_ref().serialize(serializer)
    }

    pub(super) fn deserialize<'de, D>(deserializer: D) -> Result<Arc<PathBuf>, D::Error>
    where
        D: Deserializer<'de>,
    {
        PathBuf::deserialize(deserializer).map(Arc::new)
    }
}

fn expansion_input_order(left: &ExpansionInput, right: &ExpansionInput) -> Ordering {
    (
        left.macro_call.file,
        left.macro_call.start,
        left.round,
        left.fragment_order,
        left.fragment_kind,
        left.generated_source,
    )
        .cmp(&(
            right.macro_call.file,
            right.macro_call.start,
            right.round,
            right.fragment_order,
            right.fragment_kind,
            right.generated_source,
        ))
}

fn checked_u32(value: usize) -> u32 {
    debug_assert!(value <= u32::MAX as usize);
    value as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(path: &str, source: &str) -> SourceSnapshot {
        SourceSnapshot::from_str(Path::new(path), source).expect("snapshot builds")
    }

    #[test]
    fn persistent_positions_restore_from_current_source_map() {
        let original = SourceMap::new(vec![snapshot("std/a.gg", "中\nvalue")]).unwrap();
        let file = SourceFileId::new(0);
        let span = original.span(file, 4, 9, ExpansionId::ROOT).unwrap();
        let mut current = SourceMap::new(vec![snapshot("main.gg", "fn main() {}")]).unwrap();
        current.take_unexpanded_snapshots();
        current
            .push_snapshot(original.snapshots()[0].clone())
            .unwrap();
        assert_ne!(span.table(), current.table());
        let position = Span::from_persistent(file, span.start(), span.end(), span.expansion());
        assert!(position.path().as_os_str().is_empty());
        assert_eq!((position.line(), position.column()), (0, 0));
        let rebound = current.restore_span(&position).unwrap();
        assert_eq!(rebound.table(), current.table());
        assert_eq!(
            rebound,
            current.span(file, 4, 9, ExpansionId::ROOT).unwrap()
        );

        for invalid in 0..5 {
            let mut position = position.clone();
            match invalid {
                0 => position.start = 1,
                1 => position.end = 10,
                2 => position.start = 10,
                3 => position.file = SourceFileId::new(1),
                _ => position.expansion = ExpansionId::new(1),
            }
            assert!(current.restore_span(&position).is_err());
            assert_eq!(position.table(), SourceTableId::UNBOUND);
        }
    }

    #[test]
    fn snapshot_rejects_bom_and_invalid_utf8() {
        let bom = SourceSnapshot::from_bytes(Path::new("src/main.gg"), b"\xef\xbb\xbffn main() {}");
        assert_eq!(
            bom.unwrap_err(),
            SourceError::Bom {
                path: "src/main.gg".to_owned()
            }
        );

        let invalid = SourceSnapshot::from_bytes(Path::new("src/main.gg"), b"fn main() {}\xff\xfe");
        assert_eq!(
            invalid.unwrap_err(),
            SourceError::InvalidUtf8 {
                path: "src/main.gg".to_owned(),
                offset: 12,
                position: LineColumn {
                    line: 1,
                    column: 13
                },
            }
        );
    }

    #[test]
    fn invalid_utf8_diagnostics_point_to_the_end_of_the_valid_prefix() {
        use crate::diagnostics::{Diagnostic, DiagnosticCode};

        let path = "src/main.gg";
        for (prefix, line, column) in [
            ("", 1, 1),
            ("ascii", 1, 6),
            ("中文🍊e\u{301}", 1, 6),
            ("尾\r", 2, 1),
            ("尾\n", 2, 1),
            ("尾\r\n", 2, 1),
            ("// 🙂\r\n// hello\r// 书\n// 中e\u{301}", 4, 7),
        ] {
            let offset = prefix.len();
            let expected = LineColumn { line, column };
            assert_eq!(snapshot(path, prefix).line_column(offset), Ok(expected));
            for suffix in [b"\xff\n".as_slice(), b"\xe4\xb8"] {
                let bytes = [prefix.as_bytes(), suffix].concat();
                let error = SourceSnapshot::from_bytes(path, bytes).unwrap_err();
                let diagnostic = Diagnostic::source_error(&error);
                assert_eq!(diagnostic.code(), DiagnosticCode::InvalidUtf8);
                let span = diagnostic.span().unwrap();
                assert_eq!(span.path(), Path::new(path));
                assert_eq!(span.start() as usize, offset);
                assert_eq!(span.start(), span.end());
                assert_eq!((span.line(), span.column()), (line, column));
            }
        }
    }

    #[test]
    fn owned_source_buffers_become_the_same_snapshot_without_copying_text() {
        let path = "src/main.gg";
        let text = "一\r\n二🍊\rthree\n";
        let expected = snapshot(path, text);
        let owned = text.to_owned();
        let address = owned.as_ptr();
        let from_text = SourceSnapshot::from_string(path, owned).unwrap();
        assert_eq!(from_text.bytes().as_ptr(), address);
        assert_eq!(from_text, expected);
        let bytes = text.as_bytes().to_vec();
        let address = bytes.as_ptr();
        let from_file = SourceSnapshot::from_owned_bytes(path, bytes).unwrap();
        assert_eq!(from_file.bytes().as_ptr(), address);
        assert_eq!(from_file, expected);
        assert_eq!(SourceSnapshot::from_bytes(path, text), Ok(expected));

        for bytes in [b"\xef\xbb\xbf\xff".as_slice(), b"one\r\n\xe4\xb8"] {
            let error = SourceSnapshot::from_bytes(path, bytes).unwrap_err();
            if bytes.starts_with(b"\xef\xbb\xbf") {
                assert!(matches!(error, SourceError::Bom { .. }));
            } else {
                assert!(matches!(error, SourceError::InvalidUtf8 { offset: 5, .. }));
            }
            assert_eq!(
                SourceSnapshot::from_owned_bytes(path, bytes.to_vec()),
                Err(error)
            );
        }
        let bom = "\u{feff}fn main() {}";
        let error = SourceSnapshot::from_str(path, bom).unwrap_err();
        assert_eq!(
            SourceSnapshot::from_string(path, bom.to_owned()),
            Err(error)
        );
    }

    #[test]
    fn snapshot_computes_blake3_content_hash() {
        let source = snapshot("src/main.gg", "fn main() {}\n");
        assert_eq!(
            source.content_hash(),
            *blake3::hash(b"fn main() {}\n").as_bytes()
        );
    }

    #[test]
    fn snapshot_maps_lf_crlf_and_cr_line_starts() {
        let source = snapshot("src/a.gg", "one\ntwo\r\nthree\rfour");
        assert_eq!(source.line_starts(), [0, 4, 9, 15]);
        assert_eq!(source.line_column(0), Ok(LineColumn { line: 1, column: 1 }));
        assert_eq!(source.line_column(4), Ok(LineColumn { line: 2, column: 1 }));
        assert_eq!(source.line_column(6), Ok(LineColumn { line: 2, column: 3 }));
        assert_eq!(
            source.line_column(source.content().len()),
            Ok(LineColumn { line: 4, column: 5 })
        );
        assert!(source.line_column(source.content().len() + 1).is_err());
    }

    #[test]
    fn line_column_counts_unicode_scalars_not_bytes() {
        let source = snapshot("src/main.gg", "中中x");
        // 第 1 个多字节标量从列 1 开始；偏移 0 是列 1。
        assert_eq!(source.line_column(0), Ok(LineColumn { line: 1, column: 1 }));
        // 第 3 个字符 x 的起点是字节偏移 6，列号应为 3。
        assert_eq!(source.line_column(6), Ok(LineColumn { line: 1, column: 3 }));
        // 非字符边界（字节 1，位于第一个中字内部）必须报错。
        assert!(source.line_column(1).is_err());
        assert!(source.line_column(2).is_err());
        // 字节 3 是第二个中字的起点，列号 2。
        assert_eq!(source.line_column(3), Ok(LineColumn { line: 1, column: 2 }));
    }

    #[test]
    fn line_column_uses_sparse_checkpoints_for_long_unicode_lines() {
        let unicode_line = "中".repeat(96);
        let source = snapshot("src/main.gg", &format!("{unicode_line}\r\nplain\n"));
        for column in [0, 1, 31, 32, 33, 63, 64, 95, 96] {
            assert_eq!(
                source.line_column(column * 3),
                Ok(LineColumn {
                    line: 1,
                    column: checked_u32(column + 1),
                })
            );
        }
        assert_eq!(
            source.line_column(96 * 3),
            Ok(LineColumn {
                line: 1,
                column: 97
            })
        );
        assert_eq!(
            source.line_column(96 * 3 + 2),
            Ok(LineColumn { line: 2, column: 1 })
        );
        assert_eq!(
            source.line_column(96 * 3 + 2 + 5),
            Ok(LineColumn { line: 2, column: 6 })
        );
        assert_eq!(
            source.line_column(source.content().len()),
            Ok(LineColumn { line: 3, column: 1 })
        );

        let checkpoint_boundary = snapshot("src/crlf.gg", &format!("{}\r\n", "中".repeat(32)));
        assert_eq!(
            checkpoint_boundary.line_column(32 * 3 + 1),
            Ok(LineColumn {
                line: 1,
                column: 34
            })
        );
    }

    #[test]
    fn spans_share_snapshot_paths_without_changing_serde_shape() {
        let source = snapshot("src/main.gg", "fn main() {}\n");
        let first = source.span(SourceFileId::new(0), 0, 2).unwrap();
        let second = source.span(SourceFileId::new(0), 3, 7).unwrap();
        assert!(Arc::ptr_eq(&first.path, &second.path));

        let encoded = crate::canonical::to_vec(&first).expect("span canonical encoding");
        let decoded: Span =
            crate::canonical::from_slice(&encoded).expect("span canonical decoding");
        assert_eq!(decoded.path(), Path::new("src/main.gg"));
        assert_eq!((decoded.start(), decoded.end()), (0, 2));
    }

    #[test]
    fn spans_reject_non_char_boundary_offsets() {
        let map = SourceMap::new(vec![snapshot("src/main.gg", "中啊")]).expect("single source");
        let file = map.file_id("src/main.gg").expect("registered");
        assert!(map.span(file, 1, 3, ExpansionId::ROOT).is_err());
        assert!(map.span(file, 0, 1, ExpansionId::ROOT).is_err());
        assert!(map.span(file, 0, 3, ExpansionId::ROOT).is_ok());
    }

    #[test]
    fn logical_paths_are_normalized_and_validated() {
        assert_eq!(
            normalize_logical_path(Path::new("src/./a/../b.gg")).as_deref(),
            Ok("src/b.gg")
        );
        assert_eq!(
            normalize_logical_path(Path::new("src/main.gg")).as_deref(),
            Ok("src/main.gg")
        );
        let native = Path::new("src").join("main.gg");
        assert_eq!(
            normalize_logical_path(&native).as_deref(),
            Ok("src/main.gg")
        );
        assert_eq!(
            normalize_logical_path(Path::new("src\\main.gg")).is_ok(),
            cfg!(windows)
        );
        for invalid in ["/abs/main.gg", "../escape.gg", ""] {
            assert!(
                normalize_logical_path(Path::new(invalid)).is_err(),
                "`{invalid}` 必须被拒绝"
            );
        }
    }

    #[test]
    fn logical_paths_reject_drive_prefixes_during_normalization_on_every_host() {
        for invalid in [
            "C:main.gg",
            "z:/main.gg",
            "./C:main.gg",
            "src/../z:/main.gg",
            "C:/../main.gg",
            "src/../C:/../main.gg",
        ] {
            assert_eq!(
                normalize_logical_path(Path::new(invalid)),
                Err(SourceError::InvalidPath {
                    path: invalid.to_owned(),
                }),
                "`{invalid}` 必须在规范化过程中拒绝盘符"
            );
        }
        for valid in ["version:1.gg", "docs/version:1.gg", "src/main.gg::exp1/0"] {
            assert_eq!(
                normalize_logical_path(Path::new(valid)).as_deref(),
                Ok(valid)
            );
        }
    }

    #[test]
    fn snapshot_constructors_reject_drive_prefixes_exposed_by_normalization() {
        let path = "src/../C:main.gg";
        let expected = Err(SourceError::InvalidPath {
            path: path.to_owned(),
        });
        assert_eq!(SourceSnapshot::from_bytes(path, b"source"), expected);
        assert_eq!(
            SourceSnapshot::from_owned_bytes(path, b"source".to_vec()),
            expected
        );
        assert_eq!(SourceSnapshot::from_str(path, "source"), expected);
        assert_eq!(
            SourceSnapshot::from_string(path, "source".to_owned()),
            expected
        );
    }

    #[test]
    fn source_map_assigns_ids_by_logical_path_order() {
        let map = SourceMap::new(vec![
            snapshot("src/z.gg", "z"),
            snapshot("src/a.gg", "a"),
            snapshot("lib/b.gg", "b"),
        ])
        .expect("distinct paths");
        assert_eq!(
            map.snapshots()
                .iter()
                .map(SourceSnapshot::logical_path)
                .collect::<Vec<_>>(),
            ["lib/b.gg", "src/a.gg", "src/z.gg"]
        );
        assert_eq!(map.file_id("src/a.gg").map(SourceFileId::index), Some(1));
        assert_eq!(map.file_id("src/missing.gg"), None);
        assert!(SourceMap::new(vec![snapshot("dup.gg", "a"), snapshot("dup.gg", "b")]).is_err());
    }

    #[test]
    fn push_snapshot_appends_generated_sources_deterministically() {
        let mut map =
            SourceMap::new(vec![snapshot("src/main.gg", "fn main() {}")]).expect("single source");
        let main = map.file_id("src/main.gg").expect("main registered");
        let first = map
            .push_snapshot(snapshot("src/main.gg::exp1/0", "fn one() {}"))
            .expect("generated snapshot appends");
        let second = map
            .push_snapshot(snapshot("src/main.gg::exp1/1", "fn two() {}"))
            .expect("generated snapshot appends");
        assert_eq!(main.index(), 0);
        assert_eq!(first.index(), 1);
        assert_eq!(second.index(), 2);
        assert_eq!(
            map.file_id("src/main.gg::exp1/1").map(SourceFileId::index),
            Some(2)
        );
        // 生成路径与原始路径冲突必须被拒绝，且不改变表内容。
        assert_eq!(
            map.push_snapshot(snapshot("src/main.gg", "x")),
            Err(SourceMapError::DuplicatePath("src/main.gg".to_owned()))
        );
        assert_eq!(map.snapshots().len(), 3);
    }

    #[test]
    fn rejected_builtin_prefix_preserves_file_ids_spans_and_retry_order() {
        let mut map = SourceMap::new(vec![snapshot("user/z.gg", "茶\nend")]).unwrap();
        let file = map.file_id("user/z.gg").unwrap();
        let span = map.span(file, 4, 7, ExpansionId::ROOT).unwrap();
        map.push_snapshot(snapshot("user/a.gg", "added last"))
            .unwrap();
        let original = map.clone();
        for (first, second, duplicate) in [
            ("std/b.gg", "std/b.gg", "std/b.gg"),
            ("user/z.gg", "user/a.gg", "user/a.gg"),
        ] {
            assert_eq!(
                map.prepend_builtin_prefix([snapshot(first, "one"), snapshot(second, "two")]),
                Err(SourceMapError::DuplicatePath(duplicate.to_owned()))
            );
            assert_eq!(map, original);
            assert_eq!(map.restore_span(&span).unwrap(), span);
            assert_eq!(map.snapshot(file).unwrap().content(), "茶\nend");
        }

        map.prepend_builtin_prefix([snapshot("std/z.gg", "z"), snapshot("std/a.gg", "a")])
            .unwrap();
        assert_eq!(map.table(), original.table());
        for (index, path) in ["std/z.gg", "std/a.gg", "user/a.gg", "user/z.gg"]
            .into_iter()
            .enumerate()
        {
            let id = map.file_id(path).unwrap();
            assert_eq!(id.index(), index);
            assert_eq!(map.snapshot(id).unwrap().logical_path(), path);
        }
    }

    #[test]
    fn spans_are_half_open_and_validated() {
        let map =
            SourceMap::new(vec![snapshot("src/main.gg", "fn main() {}")]).expect("single source");
        let file = map.file_id("src/main.gg").expect("registered");
        let span = map.span(file, 3, 8, ExpansionId::ROOT).expect("valid span");
        assert_eq!(span.line(), 1);
        assert_eq!(span.column(), 4);
        assert_eq!(span.path(), Path::new("src/main.gg"));
        assert!(map.span(file, 8, 3, ExpansionId::ROOT).is_err());
        assert!(map.span(file, 0, 100, ExpansionId::ROOT).is_err());
        assert!(
            map.span(SourceFileId::new(9), 0, 0, ExpansionId::ROOT)
                .is_err()
        );
    }

    #[test]
    fn expansions_register_deterministically_with_parent_chain() {
        let mut map = SourceMap::new(vec![
            snapshot("src/main.gg", "comptime source { }"),
            snapshot("generated/one.gg", "fn one() {}"),
            snapshot("generated/two.gg", "fn two() {}"),
        ])
        .expect("distinct sources");
        let main = map.file_id("src/main.gg").expect("main registered");
        let one = map.file_id("generated/one.gg").expect("one registered");
        let two = map.file_id("generated/two.gg").expect("two registered");
        let call = map.span(main, 0, 18, ExpansionId::ROOT).expect("call span");
        let definition = map
            .span(main, 0, 8, ExpansionId::ROOT)
            .expect("definition span");

        // 故意乱序输入，注册必须按调用位置、轮次、片段顺序稳定分配。
        let ids = map
            .register_expansions(vec![
                ExpansionInput {
                    parent: ExpansionId::ROOT,
                    macro_call: call.clone(),
                    macro_definition: definition.clone(),
                    generated_source: two,
                    fragment_kind: SourceSlot::Item,
                    round: 1,
                    fragment_order: 1,
                },
                ExpansionInput {
                    parent: ExpansionId::ROOT,
                    macro_call: call.clone(),
                    macro_definition: definition.clone(),
                    generated_source: one,
                    fragment_kind: SourceSlot::Item,
                    round: 1,
                    fragment_order: 0,
                },
            ])
            .expect("expansions register");
        assert_eq!(ids.iter().map(|id| id.index()).collect::<Vec<_>>(), [1, 2]);
        let first = &map.expansions()[0];
        assert_eq!(first.parent(), ExpansionId::ROOT);
        assert_eq!(first.fragment_kind(), SourceSlot::Item);
        assert_eq!(
            first.source_hash(),
            map.snapshot(one).expect("one").content_hash()
        );

        // 第二轮展开挂在第一轮之下，父链成立。
        let child = map
            .register_expansion(ExpansionInput {
                parent: ids[0],
                macro_call: map
                    .span(two, 0, 9, ids[0])
                    .expect("span in generated source"),
                macro_definition: definition,
                generated_source: one,
                fragment_kind: SourceSlot::Expression,
                round: 2,
                fragment_order: 0,
            })
            .expect("child expansion registers");
        assert_eq!(map.expansions()[2].parent(), ids[0]);
        assert_eq!(child.index(), 3);
        let generated = map.span(one, 0, 1, child).expect("nested source");
        assert_eq!(map.outermost_call(&generated), &call);
        assert_eq!(map.outermost_call(&call), &call);

        // 未知父展开必须被拒绝。
        assert!(
            map.register_expansion(ExpansionInput {
                parent: ExpansionId::new(99),
                macro_call: call,
                macro_definition: map.span(two, 0, 1, ExpansionId::ROOT).expect("valid span"),
                generated_source: one,
                fragment_kind: SourceSlot::Statement,
                round: 2,
                fragment_order: 1,
            })
            .is_err()
        );
    }

    #[test]
    fn rejected_expansion_batch_preserves_the_parent_chain_and_next_id() {
        let source = "comptime source { }";
        let mut map = SourceMap::new(vec![
            snapshot("main.gg", source),
            snapshot("output.gg", "42"),
        ])
        .unwrap();
        let main = map.file_id("main.gg").unwrap();
        let generated = map.file_id("output.gg").unwrap();
        let call = map.span(main, 0, source.len(), ExpansionId::ROOT).unwrap();
        let input = |order: u32| ExpansionInput {
            parent: ExpansionId::new(order),
            macro_call: call.clone(),
            macro_definition: call.clone(),
            generated_source: generated,
            fragment_kind: SourceSlot::Expression,
            round: 1,
            fragment_order: order,
        };
        let root = map.register_expansion(input(0)).unwrap();
        let original = map.clone();
        let missing = SourceFileId::new(42);
        let mut broken = input(2);
        broken.generated_source = missing;
        assert_eq!(
            map.register_expansions(vec![broken, input(1)]),
            Err(SourceMapError::UnknownFile(missing))
        );
        assert_eq!(map, original);

        let ids = map.register_expansions(vec![input(2), input(1)]).unwrap();
        assert_eq!(ids, [ExpansionId::new(2), ExpansionId::new(3)]);
        assert_eq!(map.expansions()[1].parent(), root);
        assert_eq!(map.expansions()[2].parent(), ids[0]);
        assert!(map.register_expansions(vec![]).unwrap().is_empty());
        assert_eq!(map.expansions().len(), 3);
    }

    #[test]
    fn cross_table_span_is_rejected() {
        let first = SourceMap::new(vec![snapshot("a.gg", "a")]).expect("first map");
        let mut second = SourceMap::new(vec![snapshot("b.gg", "b")]).expect("second map");
        let file_a = first.file_id("a.gg").expect("file a");
        let file_b = second.file_id("b.gg").expect("file b");
        // 另一张表的 span 不能在当前表注册展开。
        let foreign = first.span(file_a, 0, 1, ExpansionId::ROOT).expect("a span");
        assert_eq!(
            second.register_expansion(ExpansionInput {
                parent: ExpansionId::ROOT,
                macro_call: foreign.clone(),
                macro_definition: foreign,
                generated_source: file_b,
                fragment_kind: SourceSlot::Item,
                round: 0,
                fragment_order: 0,
            }),
            Err(SourceMapError::ForeignSpan)
        );
        // 同一张表的 span 可以注册。
        let own = second
            .span(file_b, 0, 1, ExpansionId::ROOT)
            .expect("b span");
        assert!(
            second
                .register_expansion(ExpansionInput {
                    parent: ExpansionId::ROOT,
                    macro_call: own.clone(),
                    macro_definition: own,
                    generated_source: file_b,
                    fragment_kind: SourceSlot::Item,
                    round: 0,
                    fragment_order: 0,
                })
                .is_ok()
        );
    }
}
