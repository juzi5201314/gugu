//! 按清单中的依赖键移除条目；未指定范围时保留原有的跨表移除行为。
use super::{
    GlobalArgs, OutputFormat, deps_table_name, fail, format_of, read_manifest, write_manifest,
};

/// 按点分路径返回已存在的子表；任何一段缺失返回 None（不创建）。
fn table_at<'a>(
    root: &'a mut toml::map::Map<String, toml::Value>,
    dotted: &str,
) -> Option<&'a mut toml::map::Map<String, toml::Value>> {
    let mut current = root;
    for key in dotted.split('.') {
        current = current.get_mut(key)?.as_table_mut()?;
    }
    Some(current)
}

// 只检查已有的无条件依赖表，不补空表，也不修改 target 条件依赖。
fn remove_dependency(root: &mut toml::Value, package: &str, section: Option<&str>) -> bool {
    let Some(root) = root.as_table_mut() else {
        return false;
    };
    let mut removed = false;
    for name in ["dependencies", "test-dependencies", "build.dependencies"] {
        if section.is_none_or(|selected| name == selected)
            && let Some(table) = table_at(root, name)
        {
            removed |= table.remove(package).is_some();
        }
    }
    removed
}

pub(crate) fn run_remove(
    package: &str,
    normal: bool,
    dev: bool,
    build: bool,
    options: &GlobalArgs,
) -> i32 {
    let format = format_of(options);
    let section = if normal || dev || build {
        match deps_table_name(dev, build) {
            Ok(name) => Some(name),
            Err(message) => return fail(format, 2, message),
        }
    } else {
        None
    };
    let (manifest, mut root) = match read_manifest(options) {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };
    if !remove_dependency(&mut root, package, section) {
        let location = section.map_or_else(|| "manifest".to_owned(), |name| format!("[{name}]"));
        return fail(format, 1, format!("{location} 中没有依赖 `{package}`"));
    }
    if let Err(code) = write_manifest(&manifest, &root, format) {
        return code;
    }
    if format == OutputFormat::Text {
        println!("removed `{package}`");
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remove_respects_selected_scope_and_never_creates_tables() {
        let original: toml::Value = toml::from_str(
            r#"
[dependencies]
core = "1"
[test-dependencies]
core = "2"
[build.dependencies]
core = "3"
[target.linux.dependencies]
core = "4"
[workspace.dependencies]
core = "5"
"#,
        )
        .unwrap();
        for selected in [
            None,
            Some("dependencies"),
            Some("test-dependencies"),
            Some("build.dependencies"),
        ] {
            let mut data = original.clone();
            assert!(remove_dependency(&mut data, "core", selected));
            for section in ["dependencies", "test-dependencies", "build.dependencies"] {
                let table = table_at(data.as_table_mut().unwrap(), section).unwrap();
                assert_eq!(
                    table.contains_key("core"),
                    selected.is_some_and(|name| name != section)
                );
            }
            assert_eq!(data["target"], original["target"]);
            assert_eq!(data["workspace"], original["workspace"]);
            let after = data.clone();
            assert!(!remove_dependency(&mut data, "core", selected));
            assert_eq!(data, after);
        }
        let mut empty = toml::Value::Table(toml::Table::new());
        assert!(!remove_dependency(
            &mut empty,
            "core",
            Some("build.dependencies")
        ));
        assert!(empty.as_table().unwrap().is_empty());
    }
}
