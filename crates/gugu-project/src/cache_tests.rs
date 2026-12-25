use std::collections::BTreeMap;

use flate2::{Compression, write::GzEncoder};
use sha2::{Digest, Sha256};
use tar::Builder;
use tempfile::TempDir;

use super::*;
use crate::{DependencyDomain, LockGraph, LockedPackage, PackageId, PackageSource, Version};

fn registry_id() -> PackageId {
    PackageId::new(
        "acme/data",
        Version::new(1, 2, 3),
        PackageSource::Registry {
            registry: "public".to_owned(),
        },
    )
}

fn files() -> PackageFiles {
    PackageFiles::new(BTreeMap::from([
        (
            "gugu.toml".to_owned(),
            b"[package]\nname = \"data\"\n".to_vec(),
        ),
        ("src/lib.gg".to_owned(), b"fn value() {}\n".to_vec()),
    ]))
    .expect("valid package files")
}

fn lock_for(input: &DependencyInput) -> LockGraph {
    LockGraph {
        version: 1,
        packages: vec![LockedPackage {
            id: input.package().clone(),
            checksum: Some(input.checksum()),
            dependencies: Vec::new(),
            features: BTreeMap::from([(DependencyDomain::Normal, Vec::new())]),
        }],
    }
}

fn library_input(path: &str, additions: &[(&str, &str)]) -> DependencyInput {
    let mut contents = files().files().clone();
    contents.insert(
        "gugu.toml".into(),
        format!("[package]\nname = 'data'\n[lib]\npath = '{path}'\n").into_bytes(),
    );
    for (path, content) in additions {
        contents.insert((*path).into(), content.as_bytes().to_vec());
    }
    DependencyInput::new(registry_id(), PackageFiles::new(contents).unwrap())
}

#[test]
fn library_configuration_rejects_directory_form_entries() {
    for path in ["src/lib.gg/", "src/lib.gg/.", "./src/./lib.gg/."] {
        let error = library_input(path, &[])
            .library_configuration()
            .expect_err("目录形式不能解析为 lib 文件");
        assert!(error.to_string().contains("不是文件路径"), "{error}");
    }
}

#[test]
fn library_configuration_rejects_file_ancestors() {
    for path in ["src/lib.gg", "./src/./lib.gg"] {
        let error = library_input(path, &[("src", "ordinary file")])
            .library_configuration()
            .expect_err("普通文件不能成为 lib 的祖先目录");
        assert!(error.to_string().contains("不是文件路径"), "{error}");
    }
    let input = library_input(
        "src/lib.gg",
        &[
            ("src", "ordinary file"),
            ("gugu.toml", "[package]\nname = 'data'\n"),
        ],
    );
    let error = input.library_configuration().unwrap_err();
    assert!(error.to_string().contains("不是文件路径"), "{error}");
}

#[test]
fn library_configuration_rejects_manifest_backslashes_on_every_host() {
    assert!(matches!(
        library_input(r"src\lib.gg", &[]).library_configuration(),
        Err(CacheError::Invalid { .. })
    ));
}

#[test]
fn library_configuration_preserves_relative_file_aliases_and_source_roots() {
    for (path, canonical, root) in [
        ("./src/./lib.gg", "src/lib.gg", "src"),
        ("src//lib.gg", "src/lib.gg", "src"),
        ("./api/./mod.gg", "api/mod.gg", "api"),
        ("./.api/./mod.gg", ".api/mod.gg", ".api"),
        ("./lib.gg", "lib.gg", ""),
    ] {
        let input = library_input(path, &[(canonical, "fn value() {}\n")]);
        let configuration = input.library_configuration().unwrap();
        assert_eq!(configuration.library.entry(), Path::new(canonical));
        assert_eq!(configuration.library.source_root(), Path::new(root));
        assert_eq!(configuration.targets, [configuration.library]);
        assert_eq!(configuration.declared_features, ["default"]);
    }
}

#[test]
fn library_configuration_checks_selected_entry_before_sibling_targets() {
    for (path, message) in [
        (
            "missing.gg",
            "依赖 lib 入口 `missing.gg` 不存在或不是 .gg 源码",
        ),
        (
            "src/lib.txt",
            "依赖 lib 入口 `src/lib.txt` 不存在或不是 .gg 源码",
        ),
        ("../src/lib.gg", "依赖 lib 入口不能包含父目录分量"),
    ] {
        let manifest = format!(
            "[package]\nname = 'data'\n[lib]\npath = '{path}'\n[[bin]]\nname = 'invalid name'\npath = 'src/main.gg'\n"
        );
        let input = library_input(
            path,
            &[
                ("gugu.toml", &manifest),
                ("src/main.gg", "fn main() {}\n"),
                ("src/lib.txt", "fn value() {}\n"),
            ],
        );
        let error = input.library_configuration().unwrap_err();
        assert!(error.to_string().contains(message), "{error}");
    }
}

#[test]
fn package_checksum_uses_sorted_canonical_content_stream() {
    let package = files();
    let mut expected = Sha256::new();
    expected.update(b"gugu-package-v1\n");
    for (path, bytes) in package.files() {
        expected.update((path.len() as u64).to_be_bytes());
        expected.update(path.as_bytes());
        expected.update((bytes.len() as u64).to_be_bytes());
        expected.update(bytes);
    }
    assert_eq!(package.checksum(), hex_encode(&expected.finalize()));
}

#[test]
fn directory_files_use_canonical_paths_and_checksums() {
    let root = TempDir::new().expect("创建 package 目录");
    let expected = files();
    std::fs::create_dir(root.path().join("src")).expect("创建源码目录");
    for (path, bytes) in expected.files() {
        std::fs::write(root.path().join(path), bytes).expect("写入 package 文件");
    }
    let actual = PackageFiles::from_directory(root.path()).expect("读取宿主路径");
    assert_eq!(actual.files(), expected.files());
    assert_eq!(actual.checksum(), expected.checksum());
}

#[test]
fn directory_filter_sees_only_canonical_package_paths() {
    let root = TempDir::new().unwrap();
    let expected = files();
    std::fs::create_dir(root.path().join("src")).unwrap();
    for (path, bytes) in expected.files() {
        std::fs::write(root.path().join(path), bytes).unwrap();
    }
    std::fs::write(root.path().join("src/old.tar.gz"), "not a source").unwrap();
    let filtered = PackageFiles::from_directory_filtered(root.path(), |path| {
        matches!(path, "gugu.toml" | "src/lib.gg")
    })
    .unwrap();
    assert_eq!(filtered, expected);
    assert_eq!(
        PackageFiles::from_directory(root.path())
            .unwrap()
            .files()
            .len(),
        3
    );
}

#[test]
fn logical_package_paths_reject_backslashes() {
    let error = PackageFiles::new(BTreeMap::from([(
        "src\\lib.gg".to_owned(),
        b"fn value() {}\n".to_vec(),
    )]))
    .expect_err("逻辑路径不能使用宿主分隔符");
    assert!(matches!(error, CacheError::Invalid { .. }));
}

#[test]
fn logical_package_paths_reject_noncanonical_components() {
    for path in [
        "src/./lib.gg",
        "src/lib.gg/.",
        "src/lib.gg/",
        "./src/lib.gg",
        "src//lib.gg",
        "src/../lib.gg",
    ] {
        let error = PackageFiles::new(BTreeMap::from([(path.to_owned(), Vec::new())]))
            .expect_err("逻辑路径不能包含被宿主路径解析器消除的分量");
        assert!(matches!(error, CacheError::Invalid { .. }), "{path}");
    }
    let valid = BTreeMap::from([
        (".gitignore".to_owned(), Vec::new()),
        ("src/..name.gg".to_owned(), Vec::new()),
        ("src/name..gg".to_owned(), Vec::new()),
    ]);
    assert_eq!(PackageFiles::new(valid.clone()).unwrap().files(), &valid);
}

#[test]
fn logical_package_paths_reject_drive_prefixes_on_every_host() {
    for path in ["C:lib.gg", "C:/lib.gg", "z:lib.gg", "z:/src/lib.gg"] {
        let error = PackageFiles::new(BTreeMap::from([(path.to_owned(), Vec::new())]))
            .expect_err("包内逻辑路径不能带 Windows 盘符");
        assert!(matches!(error, CacheError::Invalid { .. }), "{path}");
    }
    let valid = BTreeMap::from([
        ("version:1.txt".to_owned(), Vec::new()),
        ("docs/version:1.txt".to_owned(), Vec::new()),
    ]);
    assert_eq!(PackageFiles::new(valid.clone()).unwrap().files(), &valid);
}

fn archive_with_raw_path(path: &str, entry_type: tar::EntryType) -> Vec<u8> {
    let encoder = GzEncoder::new(Vec::new(), Compression::default());
    let mut builder = Builder::new(encoder);
    let mut header = tar::Header::new_gnu();
    // append_data 会规范化路径；直接填充 header，保留待校验的原始文本。
    header.as_mut_bytes()[..path.len()].copy_from_slice(path.as_bytes());
    header.set_entry_type(entry_type);
    header.set_mode(0o644);
    header.set_size(0);
    header.set_cksum();
    builder.append(&header, &[][..]).unwrap();
    builder.into_inner().unwrap().finish().unwrap()
}

#[test]
fn archive_rejects_noncanonical_file_paths_before_cache_publish() {
    let root = TempDir::new().unwrap();
    let cache = DependencyCache::new(root.path());
    for path in ["src/./lib.gg", "src/lib.gg/.", "src/lib.gg/"] {
        let encoded = archive_with_raw_path(path, tar::EntryType::Regular);
        let error = cache
            .store_archive(registry_id(), &"0".repeat(64), &encoded)
            .expect_err("非规范归档路径必须在 checksum 与发布之前拒绝");
        assert!(
            matches!(error, CacheError::Invalid { .. }),
            "{path}: {error}"
        );
        assert!(!root.path().join("dependencies/v1/packages").exists());
    }
}

#[test]
fn archive_rejects_drive_prefixed_paths_before_cache_publish() {
    let root = TempDir::new().unwrap();
    let cache = DependencyCache::new(root.path());
    for (path, entry_type) in [
        ("C:lib.gg", tar::EntryType::Regular),
        ("c:/src/lib.gg", tar::EntryType::Regular),
        ("Z:src", tar::EntryType::Directory),
        ("z:/src/", tar::EntryType::Directory),
    ] {
        let encoded = archive_with_raw_path(path, entry_type);
        let error = cache
            .store_archive(registry_id(), &"0".repeat(64), &encoded)
            .expect_err("盘符路径必须在 checksum 与缓存发布之前拒绝");
        assert!(
            matches!(error, CacheError::Invalid { .. }),
            "{path}: {error}"
        );
        assert!(!root.path().join("dependencies/v1/packages").exists());
    }
}

#[test]
fn archive_directory_markers_allow_only_one_trailing_separator() {
    for path in ["src", "src/", "src/nested/"] {
        let encoded = archive_with_raw_path(path, tar::EntryType::Directory);
        let files = parse_archive(&encoded).expect("合法目录标记不进入文件集合");
        assert!(files.files().is_empty(), "{path}");
    }
    for path in ["src/./", "src//", "src/../", "./", "/", ""] {
        let encoded = archive_with_raw_path(path, tar::EntryType::Directory);
        let error = parse_archive(&encoded).expect_err("目录标记也必须是规范路径");
        assert!(matches!(error, CacheError::Invalid { .. }), "{path}");
    }
}

#[test]
fn archive_directory_marker_separator_counts_toward_path_limit() {
    for length in [MAX_CACHE_PATH_BYTES - 1, MAX_CACHE_PATH_BYTES] {
        let path = format!("{}/", "a".repeat(length));
        let encoder = GzEncoder::new(Vec::new(), Compression::default());
        let mut builder = Builder::new(encoder);
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Directory);
        header.set_mode(0o755);
        header.set_size(0);
        builder.append_data(&mut header, &path, &[][..]).unwrap();
        let encoded = builder.into_inner().unwrap().finish().unwrap();
        let result = parse_archive(&encoded);
        if path.len() <= MAX_CACHE_PATH_BYTES {
            assert!(result.unwrap().files().is_empty());
        } else {
            assert!(matches!(result, Err(CacheError::Invalid { .. })));
        }
    }
}

#[cfg(unix)]
#[test]
fn directory_files_reject_drive_prefixed_names() {
    for path in ["C:lib.gg", "z:/lib.gg"] {
        let root = TempDir::new().unwrap();
        let file = root.path().join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, b"fn value() {}\n").unwrap();
        let error = PackageFiles::from_directory(root.path())
            .expect_err("Unix 文件名也不能成为带盘符的逻辑路径");
        assert!(matches!(error, CacheError::Invalid { .. }), "{path}");
    }
}

#[cfg(unix)]
#[test]
fn directory_files_reject_literal_backslashes() {
    let root = TempDir::new().expect("创建 package 目录");
    std::fs::write(root.path().join("src\\lib.gg"), b"fn value() {}\n")
        .expect("写入含反斜杠的文件名");
    let error = PackageFiles::from_directory(root.path()).expect_err("拒绝字面反斜杠");
    assert!(matches!(error, CacheError::Invalid { .. }));
}

#[test]
fn archive_is_verified_before_cache_publish_and_can_be_replayed() {
    let root = TempDir::new().expect("cache root");
    let input_files = files();
    let checksum = input_files.checksum();
    let mut encoded = Vec::new();
    {
        let encoder = GzEncoder::new(&mut encoded, Compression::default());
        let mut builder = Builder::new(encoder);
        for (path, bytes) in input_files.files() {
            let mut header = tar::Header::new_gnu();
            header.set_size(bytes.len() as u64);
            header.set_cksum();
            builder
                .append_data(&mut header, path, bytes.as_slice())
                .expect("append archive entry");
        }
        let encoder = builder.into_inner().expect("finish tar");
        encoder.finish().expect("finish gzip");
    }
    let cache = DependencyCache::new(root.path());
    let input = cache
        .store_archive(registry_id(), &checksum, &encoded)
        .expect("archive stores");
    assert_eq!(input.checksum(), checksum);
    let replay = cache
        .load(&registry_id(), Some(&checksum))
        .expect("cached input loads");
    assert_eq!(replay, input);
}

#[test]
fn checksum_failure_does_not_publish_an_archive() {
    let root = TempDir::new().expect("cache root");
    let mut encoded = Vec::new();
    {
        let encoder = GzEncoder::new(&mut encoded, Compression::default());
        let mut builder = Builder::new(encoder);
        let bytes = b"not the declared package";
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_cksum();
        builder
            .append_data(&mut header, "gugu.toml", bytes.as_slice())
            .expect("append archive entry");
        let encoder = builder.into_inner().expect("finish tar");
        encoder.finish().expect("finish gzip");
    }
    let cache = DependencyCache::new(root.path());
    let error = cache
        .store_archive(registry_id(), &"0".repeat(64), &encoded)
        .expect_err("checksum mismatch");
    assert!(matches!(error, CacheError::Checksum { .. }));
    assert!(!root.path().join("dependencies/v1/packages").exists());
}

#[test]
fn corrupted_cached_entry_is_quarantined() {
    let root = TempDir::new().expect("cache root");
    let input = DependencyInput::new(registry_id(), files());
    let cache = DependencyCache::new(root.path());
    cache.store(&input).expect("cache stores");
    let entry = root
        .path()
        .join("dependencies/v1/packages")
        .read_dir()
        .expect("package cache directory")
        .next()
        .expect("one entry")
        .expect("entry read")
        .path();
    std::fs::write(entry.join("files/src/lib.gg"), b"tampered").expect("tamper cache");
    let error = cache
        .load(&registry_id(), Some(&input.checksum()))
        .expect_err("tampered cache fails");
    assert!(matches!(error, CacheError::Corrupt { .. }));
    assert!(!entry.exists());
    assert!(
        root.path()
            .join("dependencies/v1/quarantine")
            .read_dir()
            .expect("quarantine directory")
            .next()
            .is_some()
    );
}

#[test]
fn vendor_materialization_and_lock_mapping_are_deterministic() {
    let root = TempDir::new().expect("workspace root");
    let cache_root = TempDir::new().expect("cache root");
    let input = DependencyInput::new(registry_id(), files());
    let lock = lock_for(&input);
    let vendor = root.path().join("vendor");
    materialize_vendor(&vendor, &lock, std::slice::from_ref(&input)).expect("vendor writes");
    let replay = prepare_dependency_inputs(
        &lock,
        &DependencyCache::new(cache_root.path()),
        root.path(),
        &vendor,
        CachePolicy {
            vendor: true,
            ..CachePolicy::default()
        },
    )
    .expect("vendor replays");
    assert_eq!(replay, vec![input]);
    let text = std::fs::read_to_string(vendor.join(VENDOR_RECORD)).expect("vendor record");
    assert!(text.contains("registry+public"));
    assert!(text.contains(&lock.packages[0].checksum.clone().expect("checksum")));
}

#[test]
fn vendor_content_tampering_is_rejected_without_cache_fallback() {
    let root = TempDir::new().expect("workspace root");
    let input = DependencyInput::new(registry_id(), files());
    let lock = lock_for(&input);
    let vendor = root.path().join("vendor");
    materialize_vendor(&vendor, &lock, std::slice::from_ref(&input)).expect("vendor writes");
    let directory = std::fs::read_dir(&vendor)
        .expect("vendor directory")
        .filter_map(Result::ok)
        .find(|entry| entry.file_name() != VENDOR_RECORD)
        .expect("package directory")
        .path();
    std::fs::write(directory.join("src/lib.gg"), b"tampered").expect("tamper vendor");
    let error = prepare_dependency_inputs(
        &lock,
        &DependencyCache::new(root.path().join("cache")),
        root.path(),
        &vendor,
        CachePolicy {
            vendor: true,
            offline: true,
            ..CachePolicy::default()
        },
    )
    .expect_err("tampered vendor fails");
    assert!(matches!(error, CacheError::Checksum { .. }));
}

#[test]
fn action_key_contains_all_inputs_and_is_order_independent() {
    let mut first = ActionInputs::new(b"compiler", "x86_64-linux", "x86_64-linux", "bin");
    first.set_harness(true);
    first.add_feature("default");
    first.add_feature("cli");
    first.add_instrumentation("coverage");
    first.add_source("src/main.gg", b"fn main() {}\n");
    first.add_embedded_file("assets/data", b"data");
    first.set_lock_graph(b"lock");
    first.set_cfg("target_os", "linux");
    first.set_native_link_metadata(b"link");

    let mut second = ActionInputs::new(b"compiler", "x86_64-linux", "x86_64-linux", "bin");
    second.set_harness(true);
    second.add_feature("cli");
    second.add_feature("default");
    second.add_instrumentation("coverage");
    second.add_source("src/main.gg", b"fn main() {}\n");
    second.add_embedded_file("assets/data", b"data");
    second.set_lock_graph(b"lock");
    second.set_cfg("target_os", "linux");
    second.set_native_link_metadata(b"link");
    assert_eq!(first.key(), second.key());

    second.add_source("src/main.gg", b"fn changed() {}\n");
    assert_ne!(first.key(), second.key());
    assert_eq!(first.key().hex().len(), 64);
}

#[test]
fn target_view_rejects_traversal_and_writes_artifacts_atomically() {
    let root = TempDir::new().expect("target root");
    let view = TargetView::new(root.path());
    let artifact =
        TargetArtifact::new(Path::new("bin").join("app"), b"image".to_vec()).expect("宿主路径产物");
    let paths = view
        .materialize("x86_64-linux", &[artifact])
        .expect("materialize target");
    assert_eq!(std::fs::read(&paths[0]).expect("read artifact"), b"image");
    assert!(TargetArtifact::new("../escape", Vec::new()).is_err());
    assert_eq!(
        TargetArtifact::new("bin\\app", Vec::new()).is_ok(),
        cfg!(windows)
    );
    assert!(view.materialize("../escape", &[]).is_err());
    assert!(!root.path().join("x86_64-linux/bin/app.tmp").exists());
}

#[test]
fn target_view_rejects_drive_prefixed_artifact_paths_on_every_host() {
    // 只验证构造，不物化任何异常路径。
    for path in [
        "C:",
        "c:docs",
        "Z:report.txt",
        "z:/docs/page.html",
        "C:/bin/app",
    ] {
        assert_eq!(
            TargetArtifact::new(path, Vec::new()),
            Err(CacheError::Invalid {
                path: PathBuf::from(path),
                message: "路径包含非法分量".to_owned(),
            }),
            "{path}"
        );
    }
}

#[test]
fn target_view_rejects_drive_prefixed_target_names_before_empty_batch() {
    let root = TempDir::new().expect("target root");
    let view = TargetView::new(root.path());
    for target in ["C:", "c:debug", "Z:release", "z:"] {
        assert_eq!(
            view.materialize(target, &[]),
            Err(CacheError::Invalid {
                path: PathBuf::from(target),
                message: "target 名称无效".to_owned(),
            }),
            "{target}"
        );
    }
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
}

#[test]
fn target_view_drive_validation_preserves_nonprefix_colons_and_native_paths() {
    // 只检查词法边界；宿主文件系统是否允许冒号仍由实际 I/O 决定。
    for path in [
        PathBuf::from("version:1"),
        Path::new("docs").join("version:1.html"),
        Path::new("bin").join("app"),
    ] {
        let artifact = TargetArtifact::new(&path, b"content".to_vec()).expect("no drive prefix");
        assert_eq!(artifact.relative_path(), path);
        assert_eq!(artifact.bytes(), b"content");
    }
    let root = TempDir::new().expect("target root");
    let view = TargetView::new(root.path());
    for target in ["version:1", "x86_64-linux"] {
        assert!(
            view.materialize(target, &[])
                .expect("no drive prefix")
                .is_empty()
        );
    }
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
}

#[test]
fn target_view_rejects_duplicate_artifacts_before_writing() {
    let root = TempDir::new().expect("target root");
    let view = TargetView::new(root.path());
    let target = "x86_64-linux";
    let target_root = root.path().join(target);
    let index = Path::new("docs").join("index.html");
    let module = Path::new("docs").join("module.html");
    let artifact = |path: &Path, text: &str| {
        TargetArtifact::new(path, text.as_bytes().to_vec()).expect("relative artifact path")
    };
    view.materialize(target, &[artifact(&index, "old")])
        .expect("initial materialization");
    let artifacts = [
        artifact(&index, "new index"),
        artifact(&module, "new module"),
        artifact(&index, "duplicate"),
    ];
    assert_eq!(
        view.materialize(target, &artifacts),
        Err(CacheError::Invalid {
            path: target_root.clone(),
            message: format!("target 产物重复 `{}`", index.display())
        })
    );
    let index_path = target_root.join(index);
    let module_path = target_root.join(module);
    assert_eq!(fs::read(&index_path).expect("old index"), b"old");
    assert!(!module_path.exists());
    assert_eq!(
        view.materialize(target, &artifacts[..2])
            .expect("unique artifacts"),
        [index_path.clone(), module_path.clone()]
    );
    assert_eq!(fs::read(index_path).expect("new index"), b"new index");
    assert_eq!(fs::read(module_path).expect("new module"), b"new module");
}

fn assert_target_view_rejects_file_ancestor(descendant_first: bool) {
    let root = TempDir::new().expect("target root");
    let view = TargetView::new(root.path());
    let target = "x86_64-linux";
    let target_root = root.path().join(target);
    let index = Path::new("docs").join("index.html");
    let additional = Path::new("docs").join("module.html");
    let ancestor = Path::new("docs").join("page");
    let descendant = ancestor.join("section").join("index.html");
    let artifact = |path: &Path, text: &str| {
        TargetArtifact::new(path, text.as_bytes().to_vec()).expect("relative artifact path")
    };
    view.materialize(target, &[artifact(&index, "old index")])
        .expect("initial materialization");
    let (first, second) = if descendant_first {
        (&descendant, &ancestor)
    } else {
        (&ancestor, &descendant)
    };
    let artifacts = [
        artifact(&index, "new index"),
        artifact(&additional, "new module"),
        artifact(first, "first"),
        artifact(second, "second"),
    ];
    let result = view.materialize(target, &artifacts);
    let state = (
        fs::read(target_root.join(&index)).expect("index remains readable"),
        target_root.join(&additional).exists(),
        target_root.join(&ancestor).exists(),
        target_root.join(&descendant).exists(),
    );
    assert_eq!(
        (result, state),
        (
            Err(CacheError::Invalid {
                path: target_root,
                message: format!(
                    "target 产物 `{}` 与其祖先产物 `{}` 冲突",
                    descendant.display(),
                    ancestor.display()
                ),
            }),
            (b"old index".to_vec(), false, false, false),
        ),
        "malformed batch must not write or replace any artifact"
    );
}

#[test]
fn target_view_rejects_file_ancestor_before_descendant_without_writing() {
    assert_target_view_rejects_file_ancestor(false);
}

#[test]
fn target_view_rejects_descendant_before_file_ancestor_without_writing() {
    assert_target_view_rejects_file_ancestor(true);
}

#[test]
fn target_view_allows_shared_directories_and_lexical_prefix_siblings() {
    let root = TempDir::new().expect("target root");
    let view = TargetView::new(root.path());
    let target = "x86_64-linux";
    let output = root.path().join(target);
    let first = Path::new("docs").join("page");
    let second = Path::new("docs").join("page-other").join("child.html");
    let third = Path::new("docs").join("page-other").join("other.html");
    assert!(
        view.materialize(target, &[])
            .expect("empty batch")
            .is_empty()
    );
    assert!(!output.exists());
    let artifacts = [
        TargetArtifact::new(&third, b"third".to_vec()).unwrap(),
        TargetArtifact::new(&first, b"first".to_vec()).unwrap(),
        TargetArtifact::new(&second, b"second".to_vec()).unwrap(),
    ];
    assert_eq!(
        view.materialize(target, &artifacts)
            .expect("valid siblings"),
        [
            output.join(&third),
            output.join(&first),
            output.join(&second)
        ]
    );
    assert_eq!(fs::read(output.join(first)).unwrap(), b"first");
    assert_eq!(fs::read(output.join(second)).unwrap(), b"second");
    assert_eq!(fs::read(output.join(third)).unwrap(), b"third");
}

#[test]
fn frozen_policy_is_explicitly_locked_and_offline() {
    assert_eq!(
        CachePolicy::frozen(),
        CachePolicy {
            offline: true,
            locked: true,
            vendor: false,
        }
    );
}
