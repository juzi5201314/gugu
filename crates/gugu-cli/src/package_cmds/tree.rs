//! 依赖树是锁图的只读视图；文本与 JSON 按同一方向查询相邻包。
use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    path::Path,
};

use gugu_compiler::{LockGraph, PackageId, PackageSource};
use serde_json::{Value, json};

use crate::{
    GlobalArgs,
    commands::{fail, format_of, load_project, parse_target_or_exit},
    output::{OutputFormat, emit_event},
};

#[derive(Default)]
struct Tree<'a> {
    roots: Vec<&'a PackageId>,
    children: BTreeMap<&'a PackageId, Vec<&'a PackageId>>,
}

impl<'a> Tree<'a> {
    fn forward<'p>(
        lock: &'a LockGraph,
        workspace: &Path,
        selected: impl IntoIterator<Item = &'p Path>,
        depth: Option<u32>,
    ) -> Self {
        let selected = selected.into_iter().collect::<BTreeSet<_>>();
        let include_edges = depth != Some(0);
        let mut tree = Self::default();
        for package in &lock.packages {
            let id = &package.id;
            // path 依赖也在锁图中；只有本次选中的成员目录才能产生根。
            if let PackageSource::Path { path } = id.source()
                && selected.contains(workspace.join(path).as_path())
            {
                tree.roots.push(id);
            }
            // 无依赖的 package 仍可为根或叶；children() 为未索引项返回空切片。
            if include_edges && !package.dependencies.is_empty() {
                let children = package
                    .dependencies
                    .iter()
                    .map(|edge| &edge.package)
                    .collect();
                tree.children.insert(id, children);
            }
        }
        tree
    }

    fn reverse(
        lock: &'a LockGraph,
        invert: Option<&str>,
        duplicates: bool,
        depth: Option<u32>,
    ) -> Result<Self, String> {
        let include_edges = depth != Some(0);
        // 一层反查只展开根包，因此不用为不同包名保留依赖方。
        let direct_invert = invert.filter(|_| depth == Some(1));
        let mut tree = Self::default();
        for package in &lock.packages {
            let id = &package.id;
            if invert.is_none_or(|name| id.name() == name) {
                tree.roots.push(id);
            }
            if include_edges {
                for edge in &package.dependencies {
                    if direct_invert.is_none_or(|name| edge.package.name() == name) {
                        tree.children.entry(&edge.package).or_default().push(id);
                    }
                }
            }
        }
        require_invert_match(invert, |_| !tree.roots.is_empty())?;
        tree.roots.sort_unstable();
        if duplicates {
            retain_duplicate_versions(&mut tree.roots);
        }
        // 别名或依赖域不同，仍可能指向同一对包；反向视图只列一次直接依赖方。
        for parents in tree.children.values_mut() {
            parents.sort_unstable();
            parents.dedup();
        }
        Ok(tree)
    }

    fn children(&self, package: &PackageId) -> &[&'a PackageId] {
        self.children
            .get(package)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }
}

// PackageId 已按包名、版本、来源排序；把保留的整组压入同一缓冲区。
fn retain_duplicate_versions(roots: &mut Vec<&PackageId>) {
    let mut start = 0;
    let mut kept = 0;
    while start < roots.len() {
        let mut end = start + 1;
        while end < roots.len() && roots[end].name() == roots[start].name() {
            end += 1;
        }
        // 同版本的不同来源不算重复；符合条件时仍保留组内全部来源。
        if roots[start..end]
            .iter()
            .any(|id| id.version() != roots[start].version())
        {
            roots.copy_within(start..end, kept);
            kept += end - start;
        }
        start = end;
    }
    roots.truncate(kept);
}

fn require_invert_match(
    invert: Option<&str>,
    found: impl FnOnce(&str) -> bool,
) -> Result<(), String> {
    if let Some(name) = invert
        && !found(name)
    {
        return Err(format!("锁图中没有 package `{name}`"));
    }
    Ok(())
}

fn build_tree_view<'a, 'p>(
    lock: &'a LockGraph,
    workspace: &Path,
    selected: impl IntoIterator<Item = &'p Path>,
    depth: Option<u32>,
    duplicates: bool,
    invert: Option<&str>,
    format: OutputFormat,
) -> Result<Option<Tree<'a>>, String> {
    if format == OutputFormat::JsonDiagnosticShort {
        // 项目、锁和包选择已校验；只有 --invert 的名称还可能产生诊断。
        require_invert_match(invert, |name| {
            lock.packages.iter().any(|p| p.id.name() == name)
        })?;
        return Ok(None);
    }
    if invert.is_some() || duplicates {
        Tree::reverse(lock, invert, duplicates, depth).map(Some)
    } else {
        Ok(Some(Tree::forward(lock, workspace, selected, depth)))
    }
}

/// 同一个包可能先沿较长路径到达。只在剩余层数更多时再次展开。
#[derive(Default)]
struct Visits<'a> {
    remaining: BTreeMap<&'a PackageId, u32>,
}

struct Visit {
    repeated: bool,
    truncated: bool,
    expand: bool,
}

impl<'a> Visits<'a> {
    fn record(&mut self, id: &'a PackageId, depth: Option<u32>) -> Visit {
        let remaining = depth.unwrap_or(u32::MAX);
        let (repeated, extends) = match self.remaining.entry(id) {
            Entry::Vacant(entry) => {
                entry.insert(remaining);
                (false, true)
            }
            Entry::Occupied(mut entry) => {
                let extends = remaining > *entry.get();
                if extends {
                    entry.insert(remaining);
                }
                (true, extends)
            }
        };
        Visit {
            repeated,
            truncated: remaining == 0,
            expand: extends && remaining != 0,
        }
    }
}

fn visit_text_node<'a>(
    tree: &Tree<'a>,
    id: &'a PackageId,
    depth: Option<u32>,
    prefix: &mut String,
    last: bool,
    visits: &mut Visits<'a>,
    line: &mut impl FnMut(&str, &str, &PackageId),
) {
    let marker = if last { "└── " } else { "├── " };
    line(prefix, marker, id);
    if !visits.record(id, depth).expand {
        return;
    }
    let next_depth = depth.map(|d| d.saturating_sub(1));
    let children = tree.children(id);
    if children.is_empty() {
        return;
    }
    // 只保留当前路径的前缀；回到父节点时按原字节长度恢复。
    let parent_len = prefix.len();
    prefix.push_str(if last { "    " } else { "│   " });
    let count = children.len();
    for (index, child) in children.iter().enumerate() {
        visit_text_node(
            tree,
            child,
            next_depth,
            prefix,
            index + 1 == count,
            visits,
            line,
        );
    }
    prefix.truncate(parent_len);
}

fn visit_text_lines(
    tree: &Tree<'_>,
    depth: Option<u32>,
    mut line: impl FnMut(&str, &str, &PackageId),
) {
    let mut prefix = String::new();
    for id in &tree.roots {
        visit_text_node(
            tree,
            id,
            depth,
            &mut prefix,
            true,
            &mut Visits::default(),
            &mut line,
        );
    }
}

fn package_source_json(source: &PackageSource) -> Value {
    match source {
        PackageSource::Path { path } => json!({ "kind": "path", "path": path }),
        PackageSource::Git { url, commit, tree } => json!({
            "kind": "git",
            "url": url,
            "commit": commit,
            "tree": tree,
        }),
        PackageSource::Registry { registry } => json!({
            "kind": "registry",
            "registry": registry,
        }),
    }
}

fn tree_json<'a>(
    tree: &Tree<'a>,
    id: &'a PackageId,
    depth: Option<u32>,
    visits: &mut Visits<'a>,
) -> Value {
    let visit = visits.record(id, depth);
    let children = if visit.expand { tree.children(id) } else { &[] };
    let next_depth = depth.map(|value| value.saturating_sub(1));
    let dependencies = children
        .iter()
        .map(|child| tree_json(tree, child, next_depth, visits))
        .collect();
    let mut node = json!({
        "name": id.name(),
        "version": id.version().to_string(),
        "repeated": visit.repeated,
        "truncated": visit.truncated,
    });
    // 直接移入子树；把 Vec<Value> 交给 json! 会在每层重新序列化全部后代。
    node["source"] = package_source_json(id.source());
    node["dependencies"] = Value::Array(dependencies);
    node
}

fn tree_payload(tree: &Tree<'_>, depth: Option<u32>) -> Value {
    let roots = tree
        .roots
        .iter()
        .map(|id| tree_json(tree, id, depth, &mut Visits::default()))
        .collect();
    let mut payload = json!({});
    payload["roots"] = Value::Array(roots);
    payload
}

pub(crate) fn run_tree(
    depth: Option<u32>,
    duplicates: bool,
    invert: Option<&str>,
    options: &GlobalArgs,
) -> i32 {
    let format = format_of(options);
    let target = match parse_target_or_exit(options) {
        Ok(target) => target,
        Err(code) => return code,
    };
    let (context, packages) = match load_project(options, target, false) {
        Ok(value) => value,
        Err(code) => return code,
    };
    let tree = match build_tree_view(
        &context.lock,
        context.project.workspace().root(),
        packages.iter().map(|package| package.root()),
        depth,
        duplicates,
        invert,
        format,
    ) {
        Ok(Some(tree)) => tree,
        Ok(None) => return 0,
        Err(error) => return fail(format, 2, error),
    };
    match format {
        OutputFormat::Text => {
            visit_text_lines(&tree, depth, |prefix, marker, id| {
                println!("{prefix}{marker}{id}");
            });
        }
        OutputFormat::Json => emit_event("package-tree", tree_payload(&tree, depth)),
        OutputFormat::JsonDiagnosticShort => {}
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Write as _;

    fn lock_id(name: &str) -> PackageId {
        PackageId::new(
            name,
            gugu_compiler::Version::new(1, 0, 0),
            PackageSource::Path {
                path: name.to_owned(),
            },
        )
    }

    fn lock_dependency(name: &str, package: PackageId) -> gugu_compiler::LockedDependency {
        gugu_compiler::LockedDependency {
            alias: name.to_owned(),
            package,
            domain: gugu_compiler::DependencyDomain::Normal,
            target: None,
            features: Vec::new(),
            default_features: true,
        }
    }

    #[test]
    fn tree_json_preserves_depth_repeat_and_source_shape() {
        let root = lock_id("root");
        let child = lock_id("child");
        let shared = lock_id("shared");
        let lock = LockGraph {
            version: 1,
            packages: vec![
                gugu_compiler::LockedPackage {
                    id: root.clone(),
                    checksum: None,
                    dependencies: vec![
                        lock_dependency("child", child.clone()),
                        lock_dependency("shared", shared.clone()),
                    ],
                    features: Default::default(),
                },
                gugu_compiler::LockedPackage {
                    id: child.clone(),
                    checksum: None,
                    dependencies: vec![lock_dependency("shared", shared.clone())],
                    features: Default::default(),
                },
                gugu_compiler::LockedPackage {
                    id: shared.clone(),
                    checksum: None,
                    dependencies: Vec::new(),
                    features: Default::default(),
                },
            ],
        };
        let mut visits = Visits::default();
        let view = Tree::forward(&lock, Path::new("ws"), [Path::new("ws/root")], None);
        let tree = tree_json(&view, &root, None, &mut visits);
        assert_eq!(tree["name"], "root");
        assert_eq!(tree["version"], "1.0.0");
        assert_eq!(tree["source"], json!({ "kind": "path", "path": "root" }));
        assert_eq!(tree["dependencies"][0]["name"], "child");
        assert_eq!(tree["dependencies"][1]["repeated"], true);
        let mut visits = Visits::default();
        let truncated = tree_json(&view, &root, Some(0), &mut visits);
        assert_eq!(truncated["truncated"], true);
        assert_eq!(truncated["dependencies"].as_array().unwrap().len(), 0);
    }

    fn package(id: &PackageId, children: &[(&str, &PackageId)]) -> gugu_compiler::LockedPackage {
        gugu_compiler::LockedPackage {
            id: id.clone(),
            checksum: None,
            dependencies: children
                .iter()
                .map(|(alias, id)| lock_dependency(alias, (*id).clone()))
                .collect(),
            features: Default::default(),
        }
    }

    #[test]
    fn short_diagnostics_validate_inversion_without_building_a_tree() {
        let [app, lib] = ["app", "lib"].map(lock_id);
        let lock = LockGraph {
            version: 1,
            packages: vec![package(&app, &[("renamed", &lib)]), package(&lib, &[])],
        };

        for depth in [None, Some(0), Some(1)] {
            for duplicates in [false, true] {
                for invert in [None, Some("lib"), Some("renamed"), Some("missing")] {
                    let selected = std::iter::once_with(|| -> &'static Path {
                        panic!("diagnostic-only mode must not enumerate displayed roots")
                    });
                    let actual = build_tree_view(
                        &lock,
                        Path::new("ws"),
                        selected,
                        depth,
                        duplicates,
                        invert,
                        OutputFormat::JsonDiagnosticShort,
                    );
                    let expected = Tree::reverse(&lock, invert, duplicates, depth).map(|_| ());
                    match expected {
                        Ok(()) => assert!(actual.unwrap().is_none()),
                        Err(message) => assert_eq!(actual.err(), Some(message)),
                    }
                }
            }
        }
    }

    #[test]
    fn zero_depth_keeps_root_choices_without_indexing_edges() {
        let [app, first, shared] = ["app", "core", "shared"].map(lock_id);
        let second = PackageId::new(
            "core",
            gugu_compiler::Version::new(2, 0, 0),
            PackageSource::Path {
                path: "core-next".to_owned(),
            },
        );
        let lock = LockGraph {
            version: 1,
            packages: vec![
                package(&app, &[("new", &second), ("old", &first)]),
                package(&second, &[("shared", &shared)]),
                package(&first, &[("shared", &shared)]),
                package(&shared, &[]),
            ],
        };
        let depth = Some(0);
        let compare = |full: Tree<'_>, shallow: Tree<'_>| {
            assert!(full.children.values().any(|edges| !edges.is_empty()));
            assert!(shallow.children.is_empty());
            assert_eq!(tree_payload(&full, depth), tree_payload(&shallow, depth));
        };
        let selected = [Path::new("ws/app"), Path::new("ws/shared")];
        let shallow = Tree::forward(&lock, Path::new("ws"), selected, depth);
        assert_eq!(shallow.roots, [&app, &shared]);
        compare(
            Tree::forward(&lock, Path::new("ws"), selected, None),
            shallow,
        );

        for (invert, duplicates, expected) in [
            (Some("core"), false, &[&first, &second][..]),
            (None, true, &[&first, &second][..]),
            (Some("core"), true, &[&first, &second][..]),
            (Some("shared"), true, &[][..]),
        ] {
            let shallow = Tree::reverse(&lock, invert, duplicates, depth).unwrap();
            assert_eq!(shallow.roots, expected);
            compare(
                Tree::reverse(&lock, invert, duplicates, None).unwrap(),
                shallow,
            );
        }
        assert!(Tree::reverse(&lock, Some("absent"), false, depth).is_err());
    }

    #[test]
    fn json_roots_expand_their_own_shared_dependencies() {
        let [a, b, shared, leaf] = ["a", "b", "shared", "leaf"].map(lock_id);
        let lock = LockGraph {
            version: 1,
            packages: vec![
                package(&a, &[("shared", &shared)]),
                package(&b, &[("shared", &shared)]),
                package(&shared, &[("leaf", &leaf)]),
                package(&leaf, &[]),
            ],
        };
        let tree = Tree::forward(
            &lock,
            Path::new("ws"),
            [Path::new("ws/a"), Path::new("ws/b")],
            None,
        );
        let payload = tree_payload(&tree, None);
        let roots = payload["roots"].as_array().unwrap();
        assert_eq!(roots.len(), 2);
        for (root, name) in roots.iter().zip(["a", "b"]) {
            assert_eq!(root["name"], name);
            let child = &root["dependencies"][0];
            assert_eq!(child["name"], "shared");
            assert_eq!(child["repeated"], false);
            let leaf = &child["dependencies"][0];
            assert_eq!(leaf["name"], "leaf");
            assert_eq!(leaf["dependencies"], json!([]));
        }
        let empty = Tree::reverse(&lock, None, true, None).unwrap();
        assert_eq!(tree_payload(&empty, None), json!({ "roots": [] }));
    }

    #[test]
    fn text_tree_restores_branch_prefixes_and_restarts_each_root() {
        let [a, b, left, right, shared, tip, lone] =
            ["a", "b", "left", "right", "shared", "tip", "lone"].map(lock_id);
        let lock = LockGraph {
            version: 1,
            packages: vec![
                package(
                    &a,
                    &[("left", &left), ("right", &right), ("shared", &shared)],
                ),
                package(&b, &[("shared", &shared)]),
                package(&left, &[("shared", &shared)]),
                package(&right, &[("lone", &lone)]),
                package(&shared, &[("tip", &tip)]),
                package(&tip, &[]),
                package(&lone, &[]),
            ],
        };
        let tree = Tree::forward(
            &lock,
            Path::new("ws"),
            [Path::new("ws/a"), Path::new("ws/b")],
            None,
        );
        let mut text = String::new();
        visit_text_lines(&tree, Some(2), |prefix, marker, id| {
            writeln!(text, "{prefix}{marker}{id}").unwrap();
        });
        assert_eq!(
            text,
            format!(
                "└── {a}\n\
                 {p}├── {left}\n\
                 {p}│   └── {shared}\n\
                 {p}├── {right}\n\
                 {p}│   └── {lone}\n\
                 {p}└── {shared}\n\
                 {p}{p}└── {tip}\n\
                 └── {b}\n\
                 {p}└── {shared}\n\
                 {p}{p}└── {tip}\n",
                p = "    "
            )
        );
    }

    #[test]
    fn forward_roots_match_selected_directories_without_hiding_path_dependencies() {
        let workspace = Path::new("project");
        let member = Path::new("project/member");
        let root = PackageId::new(
            "app",
            gugu_compiler::Version::new(1, 0, 0),
            PackageSource::Path {
                path: ".".to_owned(),
            },
        );
        let local = lock_id("member");
        let external = PackageId::new(
            local.name(),
            local.version().clone(),
            PackageSource::Path {
                path: "../member".to_owned(),
            },
        );
        let lock = LockGraph {
            version: 1,
            packages: vec![
                package(&root, &[("local", &local)]),
                package(&local, &[("outside", &external)]),
                package(&external, &[]),
            ],
        };
        let app = Tree::forward(&lock, workspace, [workspace], None);
        assert_eq!(app.roots, [&root]);
        assert_eq!(app.children(&root), [&local]);
        assert_eq!(app.children(&local), [&external]);
        let selected = Tree::forward(&lock, workspace, [member], None);
        assert_eq!(selected.roots, [&local]);
        assert_eq!(selected.children(&local), [&external]);
        let all = Tree::forward(&lock, workspace, [member, workspace], None);
        assert_eq!(all.roots, [&root, &local]);
    }

    #[test]
    fn forward_tree_indexes_only_nonempty_dependencies_and_keeps_leaf_nodes() {
        let [app, branch, leaf_a, leaf_b, spare] =
            ["app", "branch", "leaf-a", "leaf-b", "spare"].map(lock_id);
        let lock = LockGraph {
            version: 1,
            packages: vec![
                package(&app, &[("branch", &branch), ("leaf_a", &leaf_a)]),
                package(&branch, &[("leaf_a", &leaf_a), ("leaf_b", &leaf_b)]),
                package(&leaf_a, &[]),
                package(&leaf_b, &[]),
                package(&spare, &[]),
            ],
        };
        let tree = Tree::forward(
            &lock,
            Path::new("ws"),
            [Path::new("ws/app"), Path::new("ws/spare")],
            None,
        );
        assert_eq!(tree.roots, [&app, &spare]);
        assert_eq!(
            tree.children.keys().copied().collect::<Vec<_>>(),
            [&app, &branch]
        );

        let payload = tree_payload(&tree, None);
        let roots = payload["roots"].as_array().unwrap();
        let app_children = &roots[0]["dependencies"];
        let branch_children = &app_children[0]["dependencies"];
        for (node, name, repeated) in [
            (&branch_children[0], "leaf-a", false),
            (&branch_children[1], "leaf-b", false),
            (&app_children[1], "leaf-a", true),
            (&roots[1], "spare", false),
        ] {
            assert_eq!(node["name"], name);
            assert_eq!(node["dependencies"], json!([]));
            assert_eq!(node["repeated"], repeated);
            assert_eq!(node["truncated"], false);
        }
    }

    #[test]
    fn inverse_tree_follows_only_parent_edges_and_counts_depth_from_the_selected_package() {
        let [app, left, right, leaf, extra, own] =
            ["app", "left", "right", "leaf", "extra", "own"].map(lock_id);
        let lock = LockGraph {
            version: 1,
            packages: vec![
                package(
                    &app,
                    &[("left", &left), ("right", &right), ("extra", &extra)],
                ),
                package(&right, &[("leaf", &leaf)]),
                package(&left, &[("alias", &leaf), ("again", &leaf)]),
                package(&leaf, &[("own", &own)]),
                package(&extra, &[]),
                package(&own, &[]),
            ],
        };
        let view = Tree::reverse(&lock, Some("leaf"), false, None).unwrap();
        assert_eq!(view.roots, [&leaf]);
        assert_eq!(view.children(&leaf), [&left, &right]);
        assert_eq!(view.children(&left), [&app]);
        assert_eq!(view.children(&right), [&app]);
        assert!(view.children(&app).is_empty());
        let render = |depth| tree_json(&view, &leaf, depth, &mut Visits::default());
        let full = render(None);
        assert_eq!(full["dependencies"][0]["dependencies"][0]["name"], "app");
        assert_eq!(full["dependencies"][1]["dependencies"][0]["repeated"], true);
        let direct = render(Some(1));
        assert_eq!(direct["dependencies"][0]["truncated"], true);
        assert_eq!(direct["dependencies"][0]["dependencies"], json!([]));
        let root = render(Some(0));
        assert_eq!(root["name"], "leaf");
        assert_eq!(root["dependencies"], json!([]));
        let top = Tree::reverse(&lock, Some("app"), false, None).unwrap();
        assert_eq!(top.roots, [&app]);
        assert!(top.children(&app).is_empty());
        assert!(Tree::reverse(&lock, Some("alias"), false, None).is_err());
        assert!(Tree::reverse(&lock, Some("missing"), false, None).is_err());
    }

    #[test]
    fn inverse_tree_keeps_package_versions_and_sources_separate() {
        let v1 = lock_id("core");
        let v2 = PackageId::new(
            "core",
            gugu_compiler::Version::new(2, 0, 0),
            v1.source().clone(),
        );
        let other = PackageId::new(
            "core",
            v1.version().clone(),
            PackageSource::Path {
                path: "other".to_owned(),
            },
        );
        let [a, b] = ["a", "b"].map(lock_id);
        let lock = LockGraph {
            version: 1,
            packages: vec![
                package(&v2, &[]),
                package(&other, &[]),
                package(&v1, &[]),
                package(&a, &[("first", &v1)]),
                package(&b, &[("second", &v2)]),
            ],
        };
        let view = Tree::reverse(&lock, Some("core"), false, None).unwrap();
        assert_eq!(view.roots, [&v1, &other, &v2]);
        assert_eq!(view.children(&v1), [&a]);
        assert_eq!(view.children(&v2), [&b]);
        assert!(view.children(&other).is_empty());
    }

    #[test]
    fn one_level_inversion_indexes_only_direct_parents_of_matching_roots() {
        let [app, left, right, v1, unrelated] =
            ["app", "left", "right", "core", "unrelated"].map(lock_id);
        let v2 = PackageId::new(
            "core",
            gugu_compiler::Version::new(2, 0, 0),
            PackageSource::Registry {
                registry: "other".to_owned(),
            },
        );
        let lock = LockGraph {
            version: 1,
            packages: vec![
                package(&app, &[("left", &left), ("right", &right)]),
                package(&right, &[("new", &v2), ("unrelated", &unrelated)]),
                package(&left, &[("old", &v1), ("again", &v1)]),
                package(&v2, &[]),
                package(&v1, &[]),
                package(&unrelated, &[]),
            ],
        };
        for duplicates in [false, true] {
            let depth = Some(1);
            let full = Tree::reverse(&lock, Some("core"), duplicates, None).unwrap();
            let direct = Tree::reverse(&lock, Some("core"), duplicates, depth).unwrap();
            assert_eq!(direct.roots, [&v1, &v2]);
            assert_eq!(direct.children.len(), 2);
            assert_eq!(direct.children(&v1), [&left]);
            assert_eq!(direct.children(&v2), [&right]);
            assert!(full.children(&right).contains(&&app));
            assert_eq!(tree_payload(&direct, depth), tree_payload(&full, depth));
            let text = |view| {
                let mut result = String::new();
                visit_text_lines(view, depth, |prefix, marker, id| {
                    writeln!(result, "{prefix}{marker}{id}").unwrap();
                });
                result
            };
            assert_eq!(text(&direct), text(&full));
        }
    }

    #[test]
    fn duplicate_tree_lists_every_version_with_its_own_dependents() {
        let [app, left, right, v1, common] =
            ["app", "left", "right", "core", "common"].map(lock_id);
        let v2 = PackageId::new(
            "core",
            gugu_compiler::Version::new(2, 0, 0),
            PackageSource::Registry {
                registry: "main".to_owned(),
            },
        );
        let lock = LockGraph {
            version: 1,
            packages: vec![
                package(&app, &[("left", &left), ("right", &right)]),
                package(&right, &[("new", &v2)]),
                package(&v2, &[("common", &common)]),
                package(&left, &[("old", &v1)]),
                package(&v1, &[("common", &common)]),
                package(&common, &[]),
            ],
        };
        let view = Tree::reverse(&lock, None, true, None).unwrap();
        assert_eq!(view.roots, [&v1, &v2]);
        assert_eq!(view.children(&v1), [&left]);
        assert_eq!(view.children(&v2), [&right]);
        let direct = tree_json(&view, &v2, Some(1), &mut Visits::default());
        assert_eq!(direct["version"], "2.0.0");
        assert_eq!(direct["source"]["kind"], "registry");
        assert_eq!(direct["dependencies"][0]["name"], "right");
        assert_eq!(direct["dependencies"][0]["truncated"], true);
        let core = Tree::reverse(&lock, Some("core"), true, None).unwrap();
        assert_eq!(core.roots, view.roots);
        let common = Tree::reverse(&lock, Some("common"), true, None).unwrap();
        assert!(common.roots.is_empty());
        assert!(Tree::reverse(&lock, Some("missing"), true, None).is_err());
    }

    #[test]
    fn duplicate_groups_keep_sources_and_order_in_the_existing_root_buffer() {
        let ids = [
            ("a", 1, "one"),
            ("b", 1, "one"),
            ("b", 1, "two"),
            ("b", 2, "one"),
            ("c", 1, "one"),
            ("c", 1, "two"),
            ("d", 1, "one"),
            ("d", 2, "one"),
            ("e", 1, "one"),
        ]
        .map(|(name, major, path)| {
            PackageId::new(
                name,
                gugu_compiler::Version::new(major, 0, 0),
                PackageSource::Path { path: path.into() },
            )
        });
        for (range, expected) in [
            (0..0, &[][..]),
            (0..1, &[][..]),
            (4..6, &[][..]),
            (1..4, &[1, 2, 3][..]),
            (0..9, &[1, 2, 3, 6, 7][..]),
        ] {
            let mut roots: Vec<_> = ids[range].iter().collect();
            let pointer = roots.as_ptr();
            let capacity = roots.capacity();
            let expected: Vec<_> = expected.iter().map(|&index| &ids[index]).collect();
            retain_duplicate_versions(&mut roots);
            assert_eq!(roots, expected);
            assert_eq!(roots.as_ptr(), pointer);
            assert_eq!(roots.capacity(), capacity);
        }
        for start in 0..=ids.len() {
            for end in start..=ids.len() {
                let mut roots: Vec<_> = ids[start..end].iter().collect();
                let expected: Vec<_> = roots
                    .chunk_by(|a, b| a.name() == b.name())
                    .filter(|group| group.iter().any(|id| id.version() != group[0].version()))
                    .flatten()
                    .copied()
                    .collect();
                retain_duplicate_versions(&mut roots);
                assert_eq!(roots, expected);
            }
        }
    }

    #[test]
    fn duplicate_tree_ignores_aliases_and_different_sources_of_one_version() {
        let [app, one] = ["app", "core"].map(lock_id);
        let other = PackageId::new(
            "core",
            one.version().clone(),
            PackageSource::Path {
                path: "other".to_owned(),
            },
        );
        let lock = LockGraph {
            version: 1,
            packages: vec![
                package(&app, &[("first", &one), ("again", &one), ("other", &other)]),
                package(&one, &[]),
                package(&other, &[]),
            ],
        };
        assert!(
            Tree::reverse(&lock, None, true, None)
                .unwrap()
                .roots
                .is_empty()
        );
        let ordinary = Tree::reverse(&lock, Some("core"), false, None).unwrap();
        assert_eq!(ordinary.roots, [&one, &other]);
    }

    #[test]
    fn shorter_paths_restore_levels_hidden_by_an_earlier_depth_limit() {
        let [app, a, shared, tip, end, parent] =
            ["app", "a", "shared", "tip", "end", "parent"].map(lock_id);
        let lock = LockGraph {
            version: 1,
            packages: vec![
                package(&parent, &[("app", &app)]),
                package(&app, &[("a", &a), ("shared", &shared)]),
                package(&a, &[("shared", &shared)]),
                package(&shared, &[("tip", &tip)]),
                package(&tip, &[("end", &end)]),
                package(&end, &[]),
            ],
        };
        let forward = Tree::forward(&lock, Path::new("ws"), [Path::new("ws/app")], None);
        let reverse = Tree::reverse(&lock, Some("shared"), false, None).unwrap();
        for (view, root, child) in [(&forward, &app, "tip"), (&reverse, &shared, "parent")] {
            let tree = tree_json(view, root, Some(2), &mut Visits::default());
            let long = &tree["dependencies"][0]["dependencies"][0];
            let short = &tree["dependencies"][1];
            assert_eq!(long["name"], short["name"]);
            assert_eq!(long["truncated"], true);
            assert_eq!(long["dependencies"], json!([]));
            assert_eq!(short["repeated"], true);
            assert_eq!(short["truncated"], false);
            assert_eq!(short["dependencies"][0]["name"], child);
            assert_eq!(short["dependencies"][0]["truncated"], true);
        }
        let deeper = tree_json(&forward, &app, Some(3), &mut Visits::default());
        let tip_node = &deeper["dependencies"][1]["dependencies"][0];
        assert_eq!(tip_node["repeated"], true);
        assert_eq!(tip_node["dependencies"][0]["name"], "end");
        let full = tree_json(&forward, &app, None, &mut Visits::default());
        assert_eq!(full["dependencies"][1]["repeated"], true);
        assert_eq!(full["dependencies"][1]["dependencies"], json!([]));
    }

    #[test]
    fn tree_keeps_the_greatest_depth_already_expanded() {
        let id = lock_id("shared");
        let mut visits = Visits::default();
        assert!(visits.record(&id, Some(2)).expand);
        assert!(!visits.record(&id, Some(0)).expand);
        assert!(!visits.record(&id, Some(2)).expand);
        let extended = visits.record(&id, Some(3));
        assert!(extended.repeated && extended.expand);
        assert!(!visits.record(&id, Some(1)).expand);
    }
}
