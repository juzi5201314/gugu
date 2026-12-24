//! 锁图读写共享的节点身份与边完整性契约。
use super::{LockGraph, PackageId, PackageSource, Version, registry_lock_with_target};
use crate::ProjectError;
use tempfile::TempDir;

const DUPLICATE: &str = "锁文件包含重复 package ID";
const DANGLING: &str = "锁边指向不存在的 package";
const MALFORMED: &str = "not 只能有一个参数";
const TARGET: &str = r#"cfg(target_os = "linux")"#;

fn valid_graph() -> LockGraph {
    LockGraph::from_toml(&registry_lock_with_target(TARGET)).unwrap()
}

fn missing_id() -> PackageId {
    // 相同包名和版本，但 registry 不同，不能被现有节点错误满足。
    PackageId::new(
        "acme/core",
        Version::new(1, 0, 0),
        PackageSource::Registry {
            registry: "mirror".into(),
        },
    )
}

fn assert_error(error: ProjectError, expected: &str) {
    assert!(
        matches!(&error, ProjectError::DependencyResolution { package, message }
            if package == "gugu.lock" && message.contains(expected)),
        "预期 {expected}，实际 {error:?}"
    );
}

fn assert_writer_rejects(edit: impl FnOnce(&mut LockGraph), expected: &str) {
    let root = TempDir::new().unwrap();
    let path = root.path().join("gugu.lock");
    let mut graph = valid_graph();
    graph.write(&path).unwrap();
    let before = std::fs::read(&path).unwrap();
    assert_eq!(LockGraph::read(&path).unwrap(), graph);
    edit(&mut graph);

    // 两条公开写入路径都必须拒绝；即使编码错误，既有文件也不能被替换。
    let encoded = graph.to_toml();
    let written = graph.write(&path);
    let after = std::fs::read(&path).unwrap();
    assert!(
        encoded.is_err() && written.is_err() && after == before,
        "无效图必须在编码和写文件时拒绝，且保留旧锁：编码成功={}，写入成功={}，内容改变={}",
        encoded.is_ok(),
        written.is_ok(),
        after != before
    );
    assert_error(encoded.unwrap_err(), expected);
    assert_error(written.unwrap_err(), expected);
}

#[test]
fn lock_writer_rejects_duplicate_package_id_without_replacing_file() {
    assert_writer_rejects(
        |graph| graph.packages.push(graph.packages[1].clone()),
        DUPLICATE,
    );
}

#[test]
fn lock_writer_rejects_dangling_dependency_without_replacing_file() {
    assert_writer_rejects(
        |graph| graph.packages[0].dependencies[0].package = missing_id(),
        DANGLING,
    );
}

#[test]
fn lock_writer_preserves_duplicate_then_field_then_dangling_diagnostics() {
    let mut graph = valid_graph();
    graph.packages[0].dependencies[0].package = missing_id();
    graph.packages[0].dependencies[0].target = Some("cfg(not(true, false))".into());
    graph.packages.push(graph.packages[1].clone());
    assert_error(graph.to_toml().unwrap_err(), DUPLICATE);
    assert!(graph.packages.pop().is_some());
    assert_error(graph.to_toml().unwrap_err(), MALFORMED);
    graph.packages[0].dependencies[0].target = Some(TARGET.into());
    assert_error(graph.to_toml().unwrap_err(), DANGLING);
}

#[test]
fn lock_reader_preserves_duplicate_then_field_then_dangling_diagnostics() {
    // 手工构造无效 wire 文本，不依赖 writer 能够编码无效锁图。
    let dangling = registry_lock_with_target(TARGET).replace(
        "package = \"acme/core\", version = \"1.0.0\", source = \"registry+public\"",
        "package = \"acme/core\", version = \"1.0.0\", source = \"registry+mirror\"",
    );
    let invalid_field = dangling.replace(TARGET, "cfg(not(true, false))");
    let duplicate = format!(
        "{invalid_field}\n[[package]]\nname = \"acme/core\"\nversion = \"1.0.0\"\nsource = \"registry+public\"\ndependencies = []\nfeatures = {{ normal = [], test = [], build = [] }}\n"
    );
    assert_error(LockGraph::from_toml(&duplicate).unwrap_err(), DUPLICATE);
    assert_error(LockGraph::from_toml(&invalid_field).unwrap_err(), MALFORMED);
    assert_error(LockGraph::from_toml(&dangling).unwrap_err(), DANGLING);
}

#[test]
fn lock_writer_accepts_distinct_complete_ids_and_canonical_roundtrip() {
    let mut graph = valid_graph();
    let mut mirror = graph.packages[1].clone();
    mirror.id = missing_id();
    graph.packages[0].dependencies[0].package = mirror.id.clone();
    graph.packages.insert(0, mirror);
    let before = graph.clone();
    let text = graph.to_toml().unwrap();
    assert_eq!(graph, before);
    let decoded = LockGraph::from_toml(&text).unwrap();
    assert_eq!(decoded.packages.len(), 3);
    assert_eq!(decoded.packages[0].dependencies[0].package, missing_id());
    assert_ne!(decoded.packages[1].id, decoded.packages[2].id);
    assert_eq!(decoded.to_toml().unwrap(), text);
}
