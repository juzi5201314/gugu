//! 锁图读写共享的节点身份与边完整性契约。
use super::{
    LockGraph, PackageId, PackageSource, Project, ResolveOptions, Version, package,
    registry_lock_with_target,
};
use crate::ProjectError;
use tempfile::TempDir;

const DUPLICATE: &str = "锁文件包含重复 package ID";
const DANGLING: &str = "锁边指向不存在的 package";
const MALFORMED: &str = "not 只能有一个参数";
const TARGET: &str = r#"cfg(target_os = "linux")"#;
const NONCANONICAL_PATH: &str = "锁文件 path source 不是规范相对路径";
const PATH_ALIASES: &[&str] = &[
    "./deps/core",
    "deps//core",
    "deps/core/",
    "deps/./core",
    "deps/sub/../core",
    ".././core",
    "..//core",
    "../core/..",
    "./",
    "../",
];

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

fn path_id(name: &str, path: &str) -> PackageId {
    PackageId::new(
        name,
        Version::new(1, 0, 0),
        PackageSource::Path { path: path.into() },
    )
}

fn path_node(name: &str, path: &str) -> String {
    format!(
        "[[package]]\nname = \"{name}\"\nversion = \"1.0.0\"\nsource = \"path+{path}\"\ndependencies = []\nfeatures = {{ normal = [], test = [], build = [] }}\n"
    )
}

fn path_lock_with_edge(node_path: &str, edge_path: &str) -> String {
    format!(
        "version = 1\n[[package]]\nname = \"app\"\nversion = \"1.0.0\"\nsource = \"path+.\"\ndependencies = [{{ alias = \"core\", package = \"core\", version = \"1.0.0\", source = \"path+{edge_path}\", kind = \"normal\", features = [], default-features = true }}]\nfeatures = {{ normal = [], test = [], build = [] }}\n{}",
        path_node("core", node_path)
    )
}

#[test]
fn lock_reader_rejects_noncanonical_path_nodes() {
    let root = TempDir::new().unwrap();
    let path = root.path().join("gugu.lock");
    for &alias in PATH_ALIASES {
        let text = format!("version = 1\n{}", path_node("core", alias));
        let result = LockGraph::from_toml(&text);
        assert!(result.is_err(), "非规范路径 {alias:?} 不得读取为锁身份");
        assert_error(result.unwrap_err(), NONCANONICAL_PATH);
        std::fs::write(&path, text).unwrap();
        assert!(
            matches!(LockGraph::read(&path), Err(ProjectError::Lockfile { path: actual, message })
                if actual == path && message.contains(NONCANONICAL_PATH)),
            "{alias:?}"
        );
    }
}

#[test]
fn lock_reader_rejects_noncanonical_path_edges_before_dangling() {
    for &alias in PATH_ALIASES {
        let text = path_lock_with_edge("deps/core", alias);
        assert_error(LockGraph::from_toml(&text).unwrap_err(), NONCANONICAL_PATH);
    }
}

#[test]
fn lock_reader_rejects_alternate_spelling_as_distinct_path_identity() {
    let text = format!(
        "version = 1\n{}{}",
        path_node("core", "deps/core"),
        path_node("core", "deps//core")
    );
    assert_error(LockGraph::from_toml(&text).unwrap_err(), NONCANONICAL_PATH);
}

#[test]
fn lock_writer_rejects_noncanonical_path_nodes_without_replacing_file() {
    for &alias in PATH_ALIASES {
        // 修改无入边的根节点，保持全部已有边完整。
        assert_writer_rejects(
            |graph| graph.packages[0].id = path_id("acme/app", alias),
            NONCANONICAL_PATH,
        );
    }
}

#[test]
fn lock_writer_rejects_noncanonical_path_edges_before_dangling() {
    for &alias in PATH_ALIASES {
        assert_writer_rejects(
            |graph| graph.packages[0].dependencies[0].package = path_id("acme/core", alias),
            NONCANONICAL_PATH,
        );
    }
}

#[test]
fn lock_writer_rejects_alternate_spelling_as_distinct_path_identity() {
    assert_writer_rejects(
        |graph| {
            graph.packages[0].id = path_id("acme/app", "deps/core");
            let mut alias = graph.packages[0].clone();
            alias.id = path_id("acme/app", "deps//core");
            graph.packages.push(alias);
        },
        NONCANONICAL_PATH,
    );
}

#[test]
fn lock_canonical_relative_paths_roundtrip_verbatim() {
    let root = TempDir::new().unwrap();
    let path = root.path().join("gugu.lock");
    for source in [
        ".",
        "..",
        "../..",
        "core",
        "deps/core",
        "../core",
        "../../deps/core",
        "...",
        ".hidden",
        "../.hidden",
        "..name/ordinary",
        "version:1/资料",
        "a b/core",
    ] {
        let graph = LockGraph::from_toml(&path_lock_with_edge(source, source)).unwrap();
        let id = path_id("core", source);
        assert_eq!(graph.packages[0].dependencies[0].package, id);
        assert_eq!(graph.packages[1].id, id);
        let encoded = graph.to_toml().unwrap();
        assert_eq!(LockGraph::from_toml(&encoded).unwrap(), graph);
        graph.write(&path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), encoded);
        assert_eq!(LockGraph::read(&path).unwrap(), graph);
    }
}

#[test]
fn lock_manifest_path_aliases_still_resolve_to_canonical_identity() {
    let root = TempDir::new().unwrap();
    let app = package(
        &root,
        "app",
        "[package]\nname = 'app'\n[dependencies]\ncore = { path = '.././deps//nested/../core' }\n",
        &[("src/lib.gg", "")],
    );
    package(
        &root,
        "deps/core",
        "[package]\nname = 'core'\nversion = '1.0.0'\n",
        &[("src/lib.gg", "")],
    );
    std::fs::create_dir(root.path().join("deps/nested")).unwrap();
    let graph = Project::discover(app)
        .unwrap()
        .resolve_dependencies(ResolveOptions::default())
        .unwrap();
    assert_eq!(graph.packages.len(), 2);
    assert_eq!(
        graph.packages[0].dependencies[0].package,
        path_id("core", "../deps/core")
    );
    assert_eq!(graph.packages[1].id, path_id("core", "../deps/core"));
    let encoded = graph.to_toml().unwrap();
    let decoded = LockGraph::from_toml(&encoded).unwrap();
    assert_eq!(decoded.to_toml().unwrap(), encoded);
}
