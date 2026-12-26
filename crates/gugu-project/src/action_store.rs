//! 持久 action record store：内容寻址、原子发布、LRU 回收、损坏隔离。
//!
//! 布局：`<root>/actions/v1/entries/<key>/{meta.toml,payload.bin}`；发布经
//! `tmp/` 目录原子 rename，正在读写的 entry 不被回收：未发布的新记录、
//! 替换回滚备份以及最近使用中窗口内的 entry 一律跳过。

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gugu_base::hash::hash_domain;
use gugu_base::source::has_windows_drive_prefix;
use serde::{Deserialize, Serialize};

use super::{CacheError, invalid_error, io_error, write_file};

/// 存储 schema；编码变化时递增使旧 entry 失效。
const STORE_VERSION: u32 = 1;
/// entry 被视为「正在使用」的窗口：比写入/读取更宽的保守值。
const IN_USE_LEASE: Duration = Duration::from_secs(300);

const META_FILE: &str = "meta.toml";
const PAYLOAD_FILE: &str = "payload.bin";

/// 一条 action record 的元数据。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ActionMeta {
    /// 存储 schema 版本。
    pub version: u32,
    /// entry 对应的存储键。
    pub key: String,
    /// record 种类：`image`、`stripped-image`、`summary`。
    pub kind: String,
    /// 目标三元组名。
    pub target: String,
    /// 入口/产物名。
    pub entry: String,
    /// payload 字节数。
    pub bytes_len: u64,
    /// payload 的 blake3 摘要（十六进制）。
    pub digest: String,
    /// 创建时间（Unix 秒）。
    pub created_at: u64,
    /// 最近使用时间（Unix 秒）；读取时刷新，是 LRU 的键。
    pub last_used_at: u64,
}

/// `verify` 的结果摘要。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct VerifyReport {
    /// 检查过的 entry 数。
    pub checked: u32,
    /// 被隔离的损坏 entry 数。
    pub quarantined: u32,
}

/// `gc` 的结果摘要。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct GcReport {
    /// 被回收的 entry 数。
    pub evicted: u32,
    /// 回收的字节数。
    pub freed_bytes: u64,
    /// 回收后剩余的字节数。
    pub remaining_bytes: u64,
}

/// action record store 句柄。
#[derive(Clone, Debug)]
pub struct ActionStore {
    root: PathBuf,
}

impl ActionStore {
    /// `root` 是编译缓存根（默认 `default_cache_root()`），store 落在 `actions/v1/`。
    pub fn new(cache_root: impl Into<PathBuf>) -> Self {
        Self {
            root: cache_root.into().join("actions").join("v1"),
        }
    }

    /// store 根目录（`gugu cache dir` 打印这个）。
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 原子发布一条 record：先写临时目录再 rename；同 key 幂等覆盖。
    pub fn publish(
        &self,
        key: &str,
        kind: &str,
        target: &str,
        entry: &str,
        payload: &[u8],
    ) -> Result<PathBuf, CacheError> {
        let destination = self.entry_dir(key)?;
        let now = unix_now();
        let meta = ActionMeta {
            version: STORE_VERSION,
            key: key.to_owned(),
            kind: kind.to_owned(),
            target: target.to_owned(),
            entry: entry.to_owned(),
            bytes_len: payload.len() as u64,
            digest: hex(&hash_domain("gugu-action-payload-v1", payload)),
            created_at: now,
            last_used_at: now,
        };
        // 唯一临时目录：同秒并发发布互不踩踏。
        let tmp = self
            .root
            .join("tmp")
            .join(format!("publish-{}", super::temporary_suffix()));
        fs::create_dir_all(&tmp).map_err(|error| io_error(&tmp, error))?;
        write_file(&tmp.join(META_FILE), meta_json(&meta)?.as_bytes())?;
        write_file(&tmp.join(PAYLOAD_FILE), payload)?;
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent).map_err(|e| io_error(parent, e))?;
        }
        self.install_staged(&tmp, &destination)?;
        Ok(destination)
    }

    /// 读取并校验 record，成功后刷新 last_used_at；损坏错误由调用方隔离。
    pub fn read(&self, key: &str) -> Result<Option<(ActionMeta, Vec<u8>)>, CacheError> {
        let dir = self.entry_dir(key)?;
        if !dir.is_dir() {
            return Ok(None);
        }
        let mut meta = self.read_meta(&dir)?;
        let payload = read_payload(&dir, &meta)?;
        meta.last_used_at = unix_now();
        write_file(&dir.join(META_FILE), meta_json(&meta)?.as_bytes())?;
        Ok(Some((meta, payload)))
    }

    /// 全量校验：meta、payload 或二者的对应关系无效时移入 quarantine。
    pub fn verify(&self) -> Result<VerifyReport, CacheError> {
        let mut report = VerifyReport::default();
        for dir in self.entry_dirs()? {
            report.checked += 1;
            if self
                .read_meta(&dir)
                .and_then(|meta| read_payload(&dir, &meta))
                .is_err()
            {
                self.quarantine(&dir)?;
                report.quarantined += 1;
            }
        }
        Ok(report)
    }

    /// LRU 回收：按 last_used_at 升序淘汰至 `max_bytes` 以下；
    /// `tmp/` 写中目录与在使用窗口内的 entry 不回收。
    pub fn gc(&self, max_bytes: u64) -> Result<GcReport, CacheError> {
        let mut report = GcReport::default();
        let mut entries = Vec::new();
        for dir in self.entry_dirs()? {
            if let Ok(meta) = self.read_meta(&dir) {
                entries.push((meta.last_used_at, dir));
            }
        }
        report.remaining_bytes = self.total_bytes()?;
        if report.remaining_bytes <= max_bytes {
            return Ok(report);
        }
        entries.sort_by_key(|(used, _)| *used);
        let lease_cutoff = unix_now().saturating_sub(IN_USE_LEASE.as_secs());
        for (used, dir) in entries {
            if report.remaining_bytes <= max_bytes {
                break;
            }
            if used >= lease_cutoff {
                continue; // 在使用窗口内，不回收。
            }
            let size = dir_size(&dir);
            fs::remove_dir_all(&dir).map_err(|e| io_error(&dir, e))?;
            report.evicted += 1;
            report.freed_bytes += size;
            report.remaining_bytes = report.remaining_bytes.saturating_sub(size);
        }
        Ok(report)
    }

    /// 删除全部已发布 action record（保留 `tmp/` 内的暂存目录）。
    pub fn clean(&self) -> Result<u64, CacheError> {
        let freed = self.total_bytes()?;
        for dir in self.entry_dirs()? {
            fs::remove_dir_all(&dir).map_err(|e| io_error(&dir, e))?;
        }
        Ok(freed)
    }

    /// 容量上限：`GUGU_ACTION_CACHE_MAX_MB`（MiB）覆盖，默认 512 MiB；
    /// 合法 MiB 转换后超过 u64 字节范围时饱和到最大值。
    pub fn capacity() -> u64 {
        capacity_from_text(std::env::var("GUGU_ACTION_CACHE_MAX_MB").ok().as_deref())
    }

    /// 当前全部 entry 的 meta（CLI verify/list 用）。
    pub fn entries(&self) -> Result<Vec<ActionMeta>, CacheError> {
        let mut metas = Vec::new();
        for dir in self.entry_dirs()? {
            if let Ok(meta) = self.read_meta(&dir) {
                metas.push(meta);
            }
        }
        metas.sort_by_key(|a| a.last_used_at);
        Ok(metas)
    }

    // 旧 entry 先移走再发布新 entry：重命名失败时回滚，读者至多看到
    // 一次 miss（按未命中重算），不会读到半更新状态。
    fn install_staged(&self, tmp: &Path, destination: &Path) -> Result<(), CacheError> {
        let replaced = self.park_existing(destination)?;
        if let Err(error) = fs::rename(tmp, destination) {
            if let Some(replaced) = replaced {
                let _ = fs::rename(&replaced, destination);
            }
            return Err(io_error(destination, error));
        }
        if let Some(replaced) = replaced {
            let _ = fs::remove_dir_all(&replaced);
        }
        Ok(())
    }

    fn park_existing(&self, destination: &Path) -> Result<Option<PathBuf>, CacheError> {
        // 回滚备份也是未发布的暂存记录，不可被 entry_dirs 枚举。
        let replaced = self
            .root
            .join("tmp")
            .join(format!("replaced-{}", super::temporary_suffix()));
        if !destination.exists() {
            return Ok(None);
        }
        fs::rename(destination, &replaced).map_err(|e| io_error(destination, e))?;
        Ok(Some(replaced))
    }

    fn entry_dir(&self, key: &str) -> Result<PathBuf, CacheError> {
        // 存储键是 opaque 单一分量；在 join 之前拒绝别名和跨宿主的路径根。
        let entries = self.root.join("entries");
        if key.is_empty()
            || matches!(key, "." | "..")
            || has_windows_drive_prefix(key)
            || key.contains('/')
            || key.contains('\\')
            || key.contains('\0')
        {
            return Err(invalid_error(
                &entries,
                "action record 存储键不是单一规范相对分量",
            ));
        }
        Ok(entries.join(key))
    }

    fn entry_dirs(&self) -> Result<Vec<PathBuf>, CacheError> {
        let entries = self.root.join("entries");
        if !entries.is_dir() {
            return Ok(Vec::new());
        }
        let mut dirs = Vec::new();
        for entry in fs::read_dir(&entries).map_err(|e| io_error(&entries, e))? {
            let path = entry.map_err(|e| io_error(&entries, e))?.path();
            if path.is_dir() {
                dirs.push(path);
            }
        }
        Ok(dirs)
    }

    fn read_meta(&self, dir: &Path) -> Result<ActionMeta, CacheError> {
        let meta_path = dir.join(META_FILE);
        let text = fs::read_to_string(&meta_path).map_err(|e| io_error(&meta_path, e))?;
        let meta: ActionMeta = toml::from_str(&text)
            .map_err(|e| invalid_error(&meta_path, format!("meta 解析失败：{e}")))?;
        if meta.version != STORE_VERSION {
            return Err(invalid_error(&meta_path, "meta 版本不受支持"));
        }
        let key = dir
            .strip_prefix(self.root.join("entries"))
            .ok()
            .and_then(Path::to_str);
        if key != Some(meta.key.as_str()) {
            return Err(invalid_error(&meta_path, "meta key 与 entry 目录不符"));
        }
        Ok(meta)
    }

    fn quarantine(&self, dir: &Path) -> Result<(), CacheError> {
        let quarantine = self.root.join("quarantine");
        fs::create_dir_all(&quarantine).map_err(|e| io_error(&quarantine, e))?;
        let name = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "unknown".to_owned());
        fs::rename(dir, quarantine.join(format!("{name}-{:x}", unix_now())))
            .map_err(|e| io_error(dir, e))?;
        Ok(())
    }

    fn total_bytes(&self) -> Result<u64, CacheError> {
        let mut total = 0;
        for dir in self.entry_dirs()? {
            total += dir_size(&dir);
        }
        Ok(total)
    }
}

fn read_payload(dir: &Path, meta: &ActionMeta) -> Result<Vec<u8>, CacheError> {
    let path = dir.join(PAYLOAD_FILE);
    let payload = fs::read(&path).map_err(|e| io_error(&path, e))?;
    if hex(&hash_domain("gugu-action-payload-v1", &payload)) != meta.digest {
        return Err(invalid_error(dir, "action record payload 摘要不符"));
    }
    if payload.len() as u64 != meta.bytes_len {
        return Err(invalid_error(dir, "action record payload 长度不符"));
    }
    Ok(payload)
}

fn meta_json(meta: &ActionMeta) -> Result<String, CacheError> {
    toml::to_string_pretty(meta).map_err(|e| invalid_error(Path::new(META_FILE), e.to_string()))
}

fn dir_size(dir: &Path) -> u64 {
    fs::read_dir(dir)
        .map(|entries| {
            entries
                .filter_map(|entry| entry.ok())
                .filter_map(|entry| entry.metadata().ok())
                .map(|meta| meta.len())
                .sum()
        })
        .unwrap_or(0)
}

fn capacity_from_text(raw: Option<&str>) -> u64 {
    raw.and_then(|raw| raw.parse::<u64>().ok())
        .map_or(512 * 1024 * 1024, |mb| mb.saturating_mul(1024 * 1024))
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or_default()
}

fn hex(bytes: &[u8; 32]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use tempfile::TempDir;

    fn store(dir: &TempDir) -> ActionStore {
        ActionStore::new(dir.path())
    }

    fn age(dir: &Path, last_used_at: u64) {
        let path = dir.join(META_FILE);
        let mut meta: ActionMeta = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        meta.last_used_at = last_used_at;
        fs::write(&path, toml::to_string_pretty(&meta).unwrap()).unwrap();
    }

    fn rewrite_meta(dir: &Path, change: impl FnOnce(&mut ActionMeta)) -> Vec<u8> {
        let path = dir.join(META_FILE);
        let mut meta: ActionMeta = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        meta.last_used_at = 0;
        change(&mut meta);
        let bytes = toml::to_string_pretty(&meta).unwrap().into_bytes();
        fs::write(path, &bytes).unwrap();
        bytes
    }

    fn assert_invalid_read(
        store: &ActionStore,
        key: &str,
        path: PathBuf,
        message: &str,
        meta_bytes: Vec<u8>,
    ) {
        let dir = store.entry_dir(key).unwrap();
        assert_eq!(
            (
                store.read(key),
                fs::read(dir.join(META_FILE)).unwrap(),
                fs::read(dir.join(PAYLOAD_FILE)).unwrap(),
            ),
            (
                Err(CacheError::Invalid {
                    path,
                    message: message.to_owned(),
                }),
                meta_bytes,
                b"abc".to_vec(),
            ),
            "{key}: 损坏的记录不得刷新最后使用时间或替换数据"
        );
    }

    #[test]
    fn publish_and_read_roundtrip() {
        let temp = TempDir::new().unwrap();
        let store = store(&temp);
        store
            .publish("aa", "image", "x86_64-linux", "main", b"payload")
            .unwrap();
        let (meta, bytes) = store.read("aa").unwrap().unwrap();
        assert_eq!(bytes, b"payload");
        assert_eq!(meta.kind, "image");
        assert_eq!(meta.entry, "main");
    }

    fn assert_publish_preserves_sibling(store: &ActionStore, key: &str, sibling: &Path) {
        let sentinel = sibling.join("sentinel.txt");
        fs::create_dir_all(sibling).unwrap();
        fs::write(&sentinel, b"retain").unwrap();
        let good = store
            .publish("good.image", "image", "x86_64-linux", "main", b"good")
            .unwrap();
        let before_meta = fs::read(good.join(META_FILE)).unwrap();
        let result = store.publish(key, "image", "x86_64-linux", "main", b"invalid");
        assert_eq!(
            (
                matches!(result, Err(CacheError::Invalid { .. })),
                fs::read(&sentinel).ok(),
                sibling.join(META_FILE).exists(),
                sibling.join(PAYLOAD_FILE).exists(),
                fs::read(good.join(META_FILE)).unwrap(),
                fs::read(good.join(PAYLOAD_FILE)).unwrap(),
                fs::read_dir(store.root().join("entries")).unwrap().count(),
                fs::read_dir(store.root().join("tmp")).unwrap().count(),
            ),
            (
                true,
                Some(b"retain".to_vec()),
                false,
                false,
                before_meta,
                b"good".to_vec(),
                1,
                0
            ),
            "{key:?}: 无效键不得替换同一临时测试目录里的记录外目录"
        );
    }

    #[test]
    fn publish_rejects_parent_key_without_replacing_sibling() {
        let temp = TempDir::new().unwrap();
        let store = store(&temp);
        let sibling = store.root().join("sibling");
        assert_publish_preserves_sibling(&store, "../sibling", &sibling);
    }

    #[test]
    fn publish_rejects_absolute_key_without_replacing_sibling() {
        let temp = TempDir::new().unwrap();
        let store = store(&temp);
        let sibling = temp.path().join("other");
        assert_publish_preserves_sibling(&store, sibling.to_str().unwrap(), &sibling);
    }

    #[test]
    fn publish_rejects_nested_key_before_creating_store() {
        let temp = TempDir::new().unwrap();
        let store = store(&temp);
        let result = store.publish("nested/item", "image", "x86_64-linux", "main", b"invalid");
        assert_eq!(
            (
                matches!(result, Err(CacheError::Invalid { .. })),
                store.root().exists()
            ),
            (true, false),
            "嵌套记录不在直接枚举的集合内，不得创建临时目录或 entry"
        );
    }

    #[test]
    fn read_rejects_noncanonical_keys_without_refreshing() {
        let temp = TempDir::new().unwrap();
        let store = store(&temp);
        let invalid = [
            "",
            ".",
            "..",
            "nested/item",
            "../missing",
            "./aa.image",
            "aa.image/.",
            "aa.image/",
        ];
        let absent = invalid.map(|key| matches!(store.read(key), Err(CacheError::Invalid { .. })));
        assert!(!store.root().exists());
        let dir = store
            .publish("aa.image", "image", "x86_64-linux", "main", b"payload")
            .unwrap();
        age(&dir, 0);
        let before_meta = fs::read(dir.join(META_FILE)).unwrap();
        let present = invalid.map(|key| matches!(store.read(key), Err(CacheError::Invalid { .. })));
        assert_eq!(
            (absent, present, fs::read(dir.join(META_FILE)).unwrap()),
            ([true; 8], [true; 8], before_meta),
            "无效键不是缓存 miss，且不得刷新现有记录"
        );
        assert_eq!(fs::read(dir.join(PAYLOAD_FILE)).unwrap(), b"payload");
    }

    #[test]
    fn canonical_action_key_roundtrips_and_is_enumerated() {
        let temp = TempDir::new().unwrap();
        let store = store(&temp);
        for key in ["aa.image", "wrong-key.image", "aa.stripped-image"] {
            let path = store
                .publish(key, "image", "x86_64-linux", "main", key.as_bytes())
                .unwrap();
            assert_eq!(path, store.root().join("entries").join(key));
            let (meta, payload) = store.read(key).unwrap().unwrap();
            assert_eq!(meta.key, key);
            assert_eq!(payload, key.as_bytes());
        }
        assert_eq!(store.entries().unwrap().len(), 3);
        assert_eq!(
            store.verify().unwrap(),
            VerifyReport {
                checked: 3,
                quarantined: 0
            }
        );
        assert_eq!(store.read("missing.image").unwrap(), None);
    }

    #[test]
    fn entry_dir_validates_key_lexically_on_every_host() {
        // 只检查词法边界；不访问这些拼写指向的任何宿主路径。
        let store = ActionStore::new("cache");
        let entries = store.root().join("entries");
        for key in [
            "",
            ".",
            "..",
            "/absolute",
            "outer/inner",
            "outer/.",
            "outer/",
            "./outer",
            "../outer",
            r"outer\inner",
            r"\absolute",
            r"\\host\share",
            "C:",
            "c:relative",
            "Z:/absolute",
            r"C:\absolute",
            "nul\0byte",
        ] {
            assert_eq!(
                store.entry_dir(key),
                Err(invalid_error(
                    &entries,
                    "action record 存储键不是单一规范相对分量"
                )),
                "{key:?}"
            );
        }
        for key in [
            "aa.image",
            "wrong-key.image",
            "aa.stripped-image",
            "version:1.image",
            "缓存",
        ] {
            assert_eq!(store.entry_dir(key).unwrap(), entries.join(key), "{key:?}");
        }
    }

    fn park_old_record(store: &ActionStore) -> (PathBuf, PathBuf, Vec<u8>) {
        let destination = store
            .publish("aa.image", "image", "x86_64-linux", "main", b"old")
            .unwrap();
        let before_meta = fs::read(destination.join(META_FILE)).unwrap();
        // 经过和真实发布相同的操作，精确停在新 entry 原子安装之前。
        let parked = store.park_existing(&destination).unwrap().unwrap();
        assert_eq!(store.read("aa.image").unwrap(), None);
        (destination, parked, before_meta)
    }

    #[test]
    fn verify_does_not_quarantine_replacement_backup() {
        let temp = TempDir::new().unwrap();
        let store = store(&temp);
        let (destination, parked, before_meta) = park_old_record(&store);
        let report = store.verify().unwrap();
        assert_eq!(
            (
                report,
                fs::read(parked.join(META_FILE)).ok(),
                fs::read(parked.join(PAYLOAD_FILE)).ok(),
            ),
            (
                VerifyReport::default(),
                Some(before_meta),
                Some(b"old".to_vec())
            ),
            "替换进行中尚未发布，verify 不应检查或隔离回滚备份"
        );
        assert!(store.entries().unwrap().is_empty());
        fs::rename(&parked, &destination).unwrap();
        assert_eq!(store.read("aa.image").unwrap().unwrap().1, b"old");
    }

    #[test]
    fn gc_and_clean_do_not_count_or_remove_replacement_backup() {
        let temp = TempDir::new().unwrap();
        let store = store(&temp);
        let (destination, parked, before_meta) = park_old_record(&store);
        let report = store.gc(0).unwrap();
        let freed = store.clean().unwrap();
        assert_eq!(
            (
                report,
                freed,
                fs::read(parked.join(META_FILE)).ok(),
                fs::read(parked.join(PAYLOAD_FILE)).ok(),
            ),
            (
                GcReport::default(),
                0,
                Some(before_meta),
                Some(b"old".to_vec())
            ),
            "未发布备份不应纳入容量或 clean，必须能恢复旧记录"
        );
        fs::rename(&parked, &destination).unwrap();
        assert_eq!(store.read("aa.image").unwrap().unwrap().1, b"old");
    }

    #[test]
    fn install_staged_rolls_back_when_new_directory_is_missing() {
        let temp = TempDir::new().unwrap();
        let store = store(&temp);
        let destination = store
            .publish("aa.image", "image", "x86_64-linux", "main", b"old")
            .unwrap();
        let before_meta = fs::read(destination.join(META_FILE)).unwrap();
        let missing = store.root().join("tmp/missing");
        assert!(!missing.exists());
        assert!(matches!(
            store.install_staged(&missing, &destination),
            Err(CacheError::Io { .. })
        ));
        assert_eq!(fs::read(destination.join(META_FILE)).unwrap(), before_meta);
        assert_eq!(fs::read(destination.join(PAYLOAD_FILE)).unwrap(), b"old");
        assert_eq!(fs::read_dir(store.root().join("tmp")).unwrap().count(), 0);
        assert_eq!(
            store.verify().unwrap(),
            VerifyReport {
                checked: 1,
                quarantined: 0
            }
        );
    }

    #[test]
    fn replacing_existing_record_publishes_one_entry_and_removes_backup() {
        let temp = TempDir::new().unwrap();
        let store = store(&temp);
        let previous = store
            .publish("aa.image", "image", "x86_64-linux", "main", b"old")
            .unwrap();
        let updated = store
            .publish("aa.image", "image", "x86_64-linux", "main", b"new")
            .unwrap();
        assert_eq!(previous, updated);
        assert_eq!(store.read("aa.image").unwrap().unwrap().1, b"new");
        assert_eq!(store.entries().unwrap().len(), 1);
        assert_eq!(
            store.verify().unwrap(),
            VerifyReport {
                checked: 1,
                quarantined: 0
            }
        );
        assert_eq!(fs::read_dir(store.root().join("tmp")).unwrap().count(), 0);
    }

    #[test]
    fn read_detects_digest_mismatch() {
        let temp = TempDir::new().unwrap();
        let store = store(&temp);
        store
            .publish("aa", "image", "x86_64-linux", "main", b"payload")
            .unwrap();
        fs::write(store.root().join("entries/aa/payload.bin"), b"tampered").unwrap();
        assert!(store.read("aa").is_err());
    }

    #[test]
    fn read_rejects_mismatched_entry_key_without_refreshing() {
        let temp = TempDir::new().unwrap();
        let store = store(&temp);
        let key = "aa.image";
        let dir = store
            .publish(key, "image", "x86_64-linux", "main", b"abc")
            .unwrap();
        let before = rewrite_meta(&dir, |meta| meta.key = "bb.image".to_owned());
        assert_invalid_read(
            &store,
            key,
            dir.join(META_FILE),
            "meta key 与 entry 目录不符",
            before,
        );
    }

    fn rejects_inconsistent_length(recorded: u64) {
        let temp = TempDir::new().unwrap();
        let store = store(&temp);
        let key = "aa.image";
        let dir = store
            .publish(key, "image", "x86_64-linux", "main", b"abc")
            .unwrap();
        let before = rewrite_meta(&dir, |meta| meta.bytes_len = recorded);
        assert_invalid_read(&store, key, dir, "action record payload 长度不符", before);
    }

    #[test]
    fn read_rejects_shorter_recorded_payload_length() {
        rejects_inconsistent_length(2);
    }

    #[test]
    fn read_rejects_longer_recorded_payload_length() {
        rejects_inconsistent_length(4);
    }

    #[test]
    fn metadata_version_error_precedes_key_mismatch() {
        let temp = TempDir::new().unwrap();
        let store = store(&temp);
        let key = "aa.image";
        let dir = store
            .publish(key, "image", "x86_64-linux", "main", b"abc")
            .unwrap();
        let before = rewrite_meta(&dir, |meta| {
            meta.version = STORE_VERSION + 1;
            meta.key = "bb.image".to_owned();
        });
        assert_invalid_read(
            &store,
            key,
            dir.join(META_FILE),
            "meta 版本不受支持",
            before,
        );
    }

    #[test]
    fn digest_error_precedes_length_mismatch() {
        let temp = TempDir::new().unwrap();
        let store = store(&temp);
        let key = "aa.image";
        let dir = store
            .publish(key, "image", "x86_64-linux", "main", b"abc")
            .unwrap();
        let before = rewrite_meta(&dir, |meta| {
            meta.digest = hex(&hash_domain("gugu-action-payload-v1", b"def"));
            meta.bytes_len = 4;
        });
        assert_invalid_read(&store, key, dir, "action record payload 摘要不符", before);
    }

    #[test]
    fn verify_quarantines_inconsistent_metadata_only() {
        let temp = TempDir::new().unwrap();
        let store = store(&temp);
        let mut bad = BTreeMap::new();
        for key in ["wrong-key.image", "short.image", "long.image"] {
            let dir = store
                .publish(key, "image", "x86_64-linux", "main", b"abc")
                .unwrap();
            let before = rewrite_meta(&dir, |meta| match key {
                "wrong-key.image" => meta.key = "other.image".to_owned(),
                "short.image" => meta.bytes_len = 2,
                "long.image" => meta.bytes_len = 4,
                _ => unreachable!(),
            });
            bad.insert(key, before);
        }
        let good = store
            .publish("good.image", "image", "x86_64-linux", "main", b"abc")
            .unwrap();
        let empty = store
            .publish("empty.image", "image", "x86_64-linux", "main", b"")
            .unwrap();
        let good_meta = fs::read(good.join(META_FILE)).unwrap();
        let empty_meta = fs::read(empty.join(META_FILE)).unwrap();
        assert_eq!(
            store.verify().unwrap(),
            VerifyReport {
                checked: 5,
                quarantined: 3
            }
        );
        assert_eq!(fs::read(good.join(META_FILE)).unwrap(), good_meta);
        assert_eq!(fs::read(empty.join(META_FILE)).unwrap(), empty_meta);
        let mut moved = BTreeMap::new();
        for entry in fs::read_dir(store.root().join("quarantine")).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name();
            let name = name.to_str().unwrap();
            let key = *bad
                .keys()
                .find(|key| name.starts_with(&format!("{key}-")))
                .unwrap();
            assert!(
                moved
                    .insert(key, fs::read(entry.path().join(META_FILE)).unwrap())
                    .is_none()
            );
            assert_eq!(fs::read(entry.path().join(PAYLOAD_FILE)).unwrap(), b"abc");
        }
        assert_eq!(moved, bad);
        for key in moved.keys() {
            assert_eq!(store.read(key).unwrap(), None);
        }
        assert_eq!(store.entries().unwrap().len(), 2);
        assert_eq!(store.read("good.image").unwrap().unwrap().1, b"abc");
        assert!(store.read("empty.image").unwrap().unwrap().1.is_empty());
        assert_eq!(
            store.verify().unwrap(),
            VerifyReport {
                checked: 2,
                quarantined: 0
            }
        );
    }

    #[test]
    fn verify_accepts_matching_empty_and_nonempty_records() {
        let temp = TempDir::new().unwrap();
        let store = store(&temp);
        for (key, payload) in [
            ("aa.image", b"abc".as_slice()),
            ("bb.image", b"".as_slice()),
        ] {
            store
                .publish(key, "image", "x86_64-linux", "main", payload)
                .unwrap();
            let (meta, data) = store.read(key).unwrap().unwrap();
            assert_eq!(meta.key, key);
            assert_eq!(meta.bytes_len, payload.len() as u64);
            assert_eq!(data, payload);
        }
        assert_eq!(store.read("missing.image").unwrap(), None);
        assert_eq!(
            store.verify().unwrap(),
            VerifyReport {
                checked: 2,
                quarantined: 0
            }
        );
    }

    #[test]
    fn verify_quarantines_corrupt_entries() {
        let temp = TempDir::new().unwrap();
        let store = store(&temp);
        store
            .publish("good", "image", "x86_64-linux", "main", b"ok")
            .unwrap();
        store
            .publish("bad", "image", "x86_64-linux", "main", b"ok")
            .unwrap();
        fs::write(store.root().join("entries/bad/payload.bin"), b"bad").unwrap();
        let report = store.verify().unwrap();
        assert_eq!(report.checked, 2);
        assert_eq!(report.quarantined, 1);
        assert!(store.read("good").unwrap().is_some());
        assert_eq!(store.entries().unwrap().len(), 1);
    }

    #[test]
    fn capacity_preserves_default_zero_and_representable_mib() {
        const MIB: u64 = 1024 * 1024;
        let default = 512 * MIB;
        for raw in [
            None,
            Some(""),
            Some("invalid"),
            Some("-1"),
            Some("18446744073709551616"),
        ] {
            assert_eq!(capacity_from_text(raw), default, "{raw:?}");
        }
        for mb in [0, 1, 512, u64::MAX / MIB] {
            assert_eq!(capacity_from_text(Some(&mb.to_string())), mb * MIB, "{mb}");
        }
    }

    #[test]
    fn capacity_saturates_when_mib_conversion_overflows() {
        const MIB: u64 = 1024 * 1024;
        let max_mib = u64::MAX / MIB;
        for mb in [max_mib + 1, u64::MAX] {
            assert_eq!(capacity_from_text(Some(&mb.to_string())), u64::MAX, "{mb}");
        }
    }

    #[test]
    fn gc_keeps_old_record_with_oversized_valid_capacity() {
        let temp = TempDir::new().unwrap();
        let store = store(&temp);
        let old = store
            .publish("old.image", "image", "x86_64-linux", "main", b"retain")
            .unwrap();
        age(&old, 0);
        let report = store
            .gc(capacity_from_text(Some("17592186044416")))
            .unwrap();
        assert_eq!(report.evicted, 0);
        assert_eq!(report.freed_bytes, 0);
        assert!(report.remaining_bytes > 0);
        assert_eq!(store.read("old.image").unwrap().unwrap().1, b"retain");
    }

    #[test]
    fn gc_evicts_oldest_beyond_capacity_but_keeps_in_use() {
        let temp = TempDir::new().unwrap();
        let store = store(&temp);
        store
            .publish("old", "image", "x86_64-linux", "a", b"x")
            .unwrap();
        store
            .publish("fresh", "image", "x86_64-linux", "b", b"y")
            .unwrap();
        age(&store.root().join("entries/old"), 0);
        let report = store.gc(0).unwrap();
        assert_eq!(report.evicted, 1);
        assert!(store.read("fresh").unwrap().is_some());
        assert!(store.read("old").unwrap().is_none());
    }

    #[test]
    fn clean_removes_all_entries() {
        let temp = TempDir::new().unwrap();
        let store = store(&temp);
        store
            .publish("a", "image", "x86_64-linux", "a", b"x")
            .unwrap();
        store
            .publish("b", "stripped-image", "x86_64-linux", "a", b"y")
            .unwrap();
        store.clean().unwrap();
        assert!(store.entries().unwrap().is_empty());
    }
}
