//! `gugu doc`：公共 API 文档生成。
//!
//! 每个 package 编译所选 lib/bin 得到 `DocWorld`，渲染为 `target/doc/<pkg>/` 下的
//! HTML：模块页列出公共项签名与文档，项链接到带行锚点的源码页。`--no-deps`
//! 只生成所选 package；默认同时生成锁图中依赖 package 的文档。

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use gugu_compiler::docs::{CodeFence, DocItem, DocModule, DocWorld};
use gugu_compiler::{
    Compilation, CompileRequest, Compiler, DependencyDomain, DependencyInput, EMBEDDED_ARTIFACTS,
    LockGraph, LockedPackage, Package, PackageFiles, PackageSource, Project, Target,
    TargetArtifact, TargetName, TargetSelection, TargetView,
};
use serde_json::json;

use crate::output::{CompilationReport, OutputFormat, emit_event};
use crate::{
    GlobalArgs, RootResolution, RunDomain, emit_cli_error, print_compilation, resolve_project_lock,
};

/// `gugu doc [--open] [--no-deps]` 入口。
pub(crate) fn run(options: &GlobalArgs, open: bool, no_deps: bool) -> i32 {
    let format = options.format.unwrap_or_default();
    let selection = crate::target_selection(options);
    if !matches!(
        selection,
        TargetSelection::DefaultBuild | TargetSelection::Lib | TargetSelection::Bin(_)
    ) {
        emit_cli_error(
            format,
            "gugu doc 不支持 --test、--bench、--example 或 --all-targets；请选择 --lib 或 --bin",
        );
        return 2;
    }
    let target = match options.target.as_deref() {
        Some(name) => match TargetName::parse(name) {
            Ok(target) => target,
            Err(error) => {
                emit_cli_error(format, &error.to_string());
                return 2;
            }
        },
        None => match TargetName::host() {
            Some(target) => target,
            None => {
                emit_cli_error(format, "当前宿主不是已登记的 Gugu 目标");
                return 2;
            }
        },
    };
    let project = match Project::discover(std::env::current_dir().unwrap_or_else(|_| ".".into())) {
        Ok(project) => project,
        Err(error) => {
            emit_cli_error(format, &error.to_string());
            return 2;
        }
    };
    let packages = match project.select_packages(options.package.as_deref(), options.workspace) {
        Ok(packages) => packages,
        Err(error) => {
            emit_cli_error(format, &error.to_string());
            return 2;
        }
    };
    let (lock, inputs) =
        match resolve_project_lock(&project, &packages, options, target, format, false) {
            Ok(resolved) => resolved,
            Err(()) => return 2,
        };
    let workspace_root = project.workspace().root().to_path_buf();
    let target_dir = options
        .target_dir
        .clone()
        .unwrap_or_else(|| workspace_root.join("target"));
    let compiler = Compiler::with_artifacts(&EMBEDDED_ARTIFACTS);
    let mut output = DocOutput::default();
    for package in &packages {
        let resolved =
            RootResolution::new(&lock, &workspace_root, package, options, RunDomain::Default);
        let features = resolved.features(gugu_compiler::TargetKind::Lib);
        let target_ref = match doc_target(package, features, &selection) {
            Ok(target) => target,
            Err(message) => {
                emit_cli_error(format, &message);
                return 2;
            }
        };
        let (identity, external) = resolved.dependencies(target_ref.kind());
        let request = CompileRequest::project_target(
            package,
            target_ref,
            identity,
            target,
            features.to_vec(),
            external,
        )
        .with_dependencies(&lock, &inputs);
        #[expect(
            clippy::disallowed_methods,
            reason = "gugu doc 需要完整编译诊断和 package action 结果"
        )]
        let compilation = compiler.compile(request);
        print_compilation(
            &compilation,
            CompilationReport::BeforeDocumentation,
            options,
            target,
        );
        let name = package.package_name();
        let relative = PathBuf::from(sanitize(&name));
        if let Err(error) = output.collect(name, relative, &compilation) {
            emit_cli_error(format, &error);
            return 2;
        }
    }
    if !no_deps
        && render_dependencies(
            &project,
            &lock,
            &inputs,
            &mut output,
            &compiler,
            options,
            target,
        )
        .is_err()
    {
        return 2;
    }
    let written = match output.publish(&target_dir, format) {
        Ok(written) => written,
        Err(code) => return code,
    };
    let doc_root = target_dir.join("doc");
    let index = doc_root.join("index.html");
    if let Some(payload) = generated_payload(format, &doc_root, &written) {
        emit_event("doc-generated", payload);
    } else if format == OutputFormat::Text && !options.quiet {
        println!("doc generated: {}", index.display());
    }
    if open && !open_browser(&index) {
        emit_cli_error(format, &format!("无法在浏览器打开 `{}`", index.display()));
        return 1;
    }
    0
}

fn generated_payload(
    format: OutputFormat,
    doc_root: &Path,
    written: &[(String, PathBuf)],
) -> Option<serde_json::Value> {
    match format {
        OutputFormat::Json => Some(json!({
            "dir": doc_root.display().to_string(),
            "packages": written.iter().map(|(name, _)| name).collect::<Vec<_>>(),
        })),
        OutputFormat::Text | OutputFormat::JsonDiagnosticShort => None,
    }
}

/// 每个包只有一套页面。仅默认选择优先库；显式目标不能回退。
fn doc_target<'a>(
    package: &'a Package,
    features: &[String],
    selection: &TargetSelection,
) -> Result<&'a Target, String> {
    let candidates = package
        .select_targets_in(selection, features)
        .map_err(|error| error.to_string())?;
    if matches!(selection, TargetSelection::DefaultBuild)
        && let Some(lib) = candidates
            .iter()
            .find(|t| t.kind() == gugu_compiler::TargetKind::Lib)
    {
        return Ok(*lib);
    }
    if matches!(selection, TargetSelection::Bin(None)) && candidates.len() > 1 {
        return Err(format!(
            "package `{}` 有多个 bin，请用 `--bin <name>` 指定文档目标",
            package.package_name()
        ));
    }
    candidates.into_iter().next().ok_or_else(|| {
        format!(
            "package `{}` 没有 lib/bin target，无法生成文档",
            package.package_name()
        )
    })
}

/// 成员选择只决定要编译的工作区页面，不改变依赖属于工作区还是外部的判断。
fn external_doc_inputs<'a>(
    project: &Project,
    lock: &'a LockGraph,
    inputs: &'a [DependencyInput],
) -> Result<Vec<(&'a LockedPackage, &'a PackageFiles)>, String> {
    let root = project.workspace().root();
    let members: BTreeSet<_> = project.packages().iter().map(Package::root).collect();
    let verified: BTreeMap<_, _> = inputs
        .iter()
        .map(|input| (input.package(), input.files()))
        .collect();
    let mut external = Vec::new();
    for locked in &lock.packages {
        if matches!(locked.id.source(), PackageSource::Path { path }
            if members.contains(root.join(path).as_path()))
        {
            continue;
        }
        let Some(&files) = verified.get(&locked.id) else {
            return Err(format!("依赖 `{}` 缺少已校验的锁定输入", locked.id));
        };
        external.push((locked, files));
    }
    Ok(external)
}

/// 渲染锁图中非 workspace 成员的依赖 package 文档。
fn render_dependencies(
    project: &Project,
    lock: &LockGraph,
    dependency_inputs: &[DependencyInput],
    output: &mut DocOutput,
    compiler: &Compiler,
    options: &GlobalArgs,
    target: TargetName,
) -> Result<(), ()> {
    let format = options.format.unwrap_or_default();
    let dependencies = external_doc_inputs(project, lock, dependency_inputs)
        .map_err(|message| emit_cli_error(format, &message))?;
    if dependencies.is_empty() {
        return Ok(());
    }
    // pid + 纳秒随机后缀：共享 /tmp 上其他本地用户无法预建或冒充固定目录。
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    let dep_src_root =
        std::env::temp_dir().join(format!("gugu-doc-src-{}-{nonce:x}", std::process::id()));
    // 失败也要清理临时依赖源码：把 return Err(()) 改为 dep_error + break。
    let mut dep_error = false;
    for (locked, files) in dependencies {
        // 物化到本次运行唯一的临时目录而非 doc 输出目录：放在工作区内会让
        // find_workspace_manifest 把依赖清单归进宿主 workspace，导致非成员错误；
        // 共享固定目录则会让并行的 gugu doc 互相清空依赖源码。
        let dep_root = dep_src_root.join(sanitize(&locked.id.to_string()));
        if let Err(message) = materialize_package(&dep_root, files) {
            emit_cli_error(format, &message);
            dep_error = true;
            break;
        }
        let dep_project = match Project::discover(&dep_root) {
            Ok(project) => project,
            Err(error) => {
                emit_cli_error(
                    format,
                    &format!("依赖 `{}` 清单读取失败：{error}", locked.id),
                );
                dep_error = true;
                break;
            }
        };
        let Some(dep_package) = dep_project.packages().iter().find(|package| {
            package.package_name() == locked.id.name() || package.name() == locked.id.name()
        }) else {
            emit_cli_error(
                format,
                &format!(
                    "依赖 `{}` 在 `{}` 中没有对应 package",
                    locked.id,
                    dep_root.display()
                ),
            );
            dep_error = true;
            break;
        };
        // 用锁图记录的真实启用特性：feature 门控的公共 API 才能进入依赖文档。
        let features = locked
            .features
            .get(&DependencyDomain::Normal)
            .cloned()
            .unwrap_or_default();
        let Ok(target_ref) = doc_target(dep_package, &features, &TargetSelection::DefaultBuild)
        else {
            continue;
        };
        let external: BTreeSet<String> = locked
            .dependencies
            .iter()
            .filter(|dependency| dependency.domain == DependencyDomain::Normal)
            .map(|dependency| dependency.alias.clone())
            .collect();
        let request = CompileRequest::project_target(
            dep_package,
            target_ref,
            locked.id.to_string(),
            target,
            features,
            external,
        )
        .with_dependencies(lock, dependency_inputs);
        #[expect(
            clippy::disallowed_methods,
            reason = "依赖文档生成需要完整编译诊断和 package action 结果"
        )]
        let compilation = compiler.compile(request);
        print_compilation(
            &compilation,
            CompilationReport::BeforeDocumentation,
            options,
            target,
        );
        if compilation.exit_code() != 0 {
            dep_error = true;
            break;
        }
        let name = locked.id.to_string();
        let relative = Path::new("deps").join(sanitize(&name));
        if let Err(error) = output.collect(name, relative, &compilation) {
            emit_cli_error(format, &error);
            dep_error = true;
            break;
        }
    }
    let _ = fs::remove_dir_all(&dep_src_root);
    if dep_error {
        return Err(());
    }
    Ok(())
}

/// 把已校验的依赖文件集物化到本进程的 `gugu-doc-src-<pid>/` 供
/// Project::discover 读取；先清空目标目录，防止已删除的源文件残留参与编译。
fn materialize_package(dir: &Path, files: &PackageFiles) -> Result<(), String> {
    if dir.exists() {
        fs::remove_dir_all(dir)
            .map_err(|error| format!("清理 `{}` 失败：{error}", dir.display()))?;
    }
    for (path, bytes) in files.files() {
        let file = dir.join(path);
        if let Some(parent) = file.parent() {
            fs::create_dir_all(parent)
                .map_err(|error| format!("物化 `{}` 失败：{error}", file.display()))?;
        }
        fs::write(&file, bytes)
            .map_err(|error| format!("物化 `{}` 失败：{error}", file.display()))?;
    }
    Ok(())
}

fn sanitize(name: &str) -> String {
    name.chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
                ch
            } else {
                '_'
            }
        })
        .collect()
}

const STYLE: &str = "body{font-family:system-ui,sans-serif;margin:2em;line-height:1.5}\
pre{background:#f6f8fa;padding:.6em;overflow-x:auto}\
.sig{font-family:ui-monospace,monospace}\
table{border-collapse:collapse}td,th{padding:.2em .8em .2em 0;text-align:left;vertical-align:top}\
.kind{color:#8250df}nav a{margin-right:1em}\
.src{white-space:pre;overflow:auto;font-family:ui-monospace,monospace}\
.src .line{display:inline-block;min-width:100%}\
.src .l{color:#6e7781;display:inline-block;width:4em}\
h3:target,h4:target,h5:target,.src .line:target{background:#fff3bf;scroll-margin-top:1em}\
a{color:#0969da;text-decoration:none}a:hover,a:focus-visible{text-decoration:underline}";

fn esc(text: &str) -> Cow<'_, str> {
    let bytes = text.as_bytes();
    let mut entities = memchr::memchr3_iter(b'&', b'<', b'>', bytes);
    let mut quotes = memchr::memchr_iter(b'"', bytes);
    let mut entity = entities.next().unwrap_or(text.len());
    let mut quote = quotes.next().unwrap_or(text.len());
    if entity == text.len() && quote == text.len() {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut start = 0;
    // 合并两个递增游标，跳过没有记号的长段，不重新扫描已写出的实体。
    while entity < text.len() || quote < text.len() {
        let index = if entity < quote {
            let index = entity;
            entity = entities.next().unwrap_or(text.len());
            index
        } else {
            let index = quote;
            quote = quotes.next().unwrap_or(text.len());
            index
        };
        let replacement = match bytes[index] {
            b'&' => "&amp;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            b'"' => "&quot;",
            _ => unreachable!("HTML marker iterators return only the four ASCII markers"),
        };
        // 只有单字节 ASCII 记号触发切分，UTF-8 的其它字节整段保留。
        out.push_str(&text[start..index]);
        out.push_str(replacement);
        start = index + 1;
    }
    out.push_str(&text[start..]);
    Cow::Owned(out)
}

fn page(title: &str, write_body: impl FnOnce(&mut String)) -> String {
    let mut html = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{}</title><style>{STYLE}</style></head><body>",
        esc(title)
    );
    write_body(&mut html);
    html.push_str("</body></html>");
    html
}

fn backtick_runs(text: &str) -> impl Iterator<Item = (usize, usize)> + Clone {
    let mut cursor = 0;
    std::iter::from_fn(move || {
        let start = cursor + text[cursor..].find('`')?;
        cursor = text.len() - text[start..].trim_start_matches('`').len();
        Some((start, cursor - start))
    })
}

fn write_inline_html(out: &mut String, text: &str) {
    if !text.contains('`') {
        out.push_str(&esc(text));
        return;
    }
    let mut runs = backtick_runs(text);
    let mut cursor = 0;
    while let Some(open @ (start, width)) = runs.next() {
        let Some(close @ (end, end_width)) = runs.next() else {
            break;
        };
        // 相邻同宽的标记已经是最近配对，不需要为后续标记建立索引。
        if width != end_width {
            write_mixed_inline_html(out, text, cursor, [open, close].into_iter().chain(runs));
            return;
        }
        write_inline_code(out, &text[cursor..start], &text[start + width..end]);
        cursor = end + width;
    }
    out.push_str(&esc(&text[cursor..]));
}

fn write_mixed_inline_html(
    out: &mut String,
    text: &str,
    mut cursor: usize,
    mut runs: impl Iterator<Item = (usize, usize)> + Clone,
) {
    // 先标记每种长度的末次位置。孤立标记保留为正文，不吞掉后面其它长度的代码段。
    let mut last = BTreeMap::new();
    for (start, width) in runs.clone() {
        last.insert(width, start);
    }
    while let Some((start, width)) = runs.next() {
        if last[&width] == start {
            continue;
        }
        let Some((end, _)) = runs.find(|&(_, size)| size == width) else {
            break;
        };
        write_inline_code(out, &text[cursor..start], &text[start + width..end]);
        cursor = end + width;
    }
    out.push_str(&esc(&text[cursor..]));
}

fn write_inline_code(out: &mut String, prefix: &str, code: &str) {
    out.push_str(&esc(prefix));
    out.push_str("<code>");
    out.push_str(&esc(code));
    out.push_str("</code>");
}

enum DocView {
    Body,
    Summary,
}

// 目录摘要和详情共用段落、围栏边界。先合并同一段的行，再匹配行内反引号。
fn render_docs(out: &mut String, docs: &str, view: DocView) {
    let mut paragraph = String::new();
    let mut lines = docs.lines().peekable();
    while let Some(line) = lines.next() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some((open, _)) = CodeFence::open(line) {
            let example = lines.by_ref().take_while(|line| !open.closes(line));
            if matches!(view, DocView::Summary) {
                // 跳过整个示例，包括内部的空行和较短的反引号行。
                let _ = example.count();
                continue;
            }
            out.push_str("<pre><code>");
            for row in example {
                out.push_str(&esc(row));
                out.push('\n');
            }
            out.push_str("</code></pre>");
            continue;
        }
        // 单行段落直接借用；仅需要合并多行时才填入可复用的缓冲区。
        paragraph.clear();
        while let Some(row) =
            lines.next_if(|s| !s.trim().is_empty() && CodeFence::open(s).is_none())
        {
            if paragraph.is_empty() {
                paragraph.push_str(line);
            }
            paragraph.push(' ');
            paragraph.push_str(row.trim());
        }
        let text = if paragraph.is_empty() {
            line
        } else {
            &paragraph
        };
        if matches!(view, DocView::Summary) {
            write_inline_html(out, text);
            return;
        }
        out.push_str("<p>");
        write_inline_html(out, text);
        out.push_str("</p>");
    }
}

fn write_declaration_html(
    out: &mut String,
    item: &DocItem,
    module: &DocModule,
    level: u8,
    name: &str,
) {
    let anchor = esc(name);
    write!(
        out,
        "<h{level} id=\"i-{anchor}\"><span class=\"kind\">{}</span> <a href=\"#i-{anchor}\"><code>{}</code></a> <a href=\"src/{}.html#L{}\">[source]</a></h{level}>\
         <pre class=\"sig\"><code>{}</code></pre>",
        item.kind,
        esc(&item.name),
        esc(&module.path),
        item.line,
        esc(&item.signature)
    )
    .expect("写入 String 不会失败");
    render_docs(out, &item.docs, DocView::Body);
}

// 不同命名空间的项、字段与方法、不同特化的方法都可以同名。
fn anchored(items: &[DocItem]) -> impl Iterator<Item = (&DocItem, Cow<'_, str>)> {
    let mut occurrences = BTreeMap::new();
    items.iter().map(move |item| {
        let number = occurrences.entry(item.name.as_str()).or_insert(0_usize);
        *number += 1;
        let anchor = if *number == 1 {
            Cow::Borrowed(item.name.as_str())
        } else {
            Cow::Owned(format!("{}-{number}", item.name))
        };
        (item, anchor)
    })
}

fn write_item_html(
    out: &mut String,
    item: &DocItem,
    module: &DocModule,
    anchor: &str,
    qualified: &mut String,
) {
    write_declaration_html(out, item, module, 3, anchor);
    for (member, suffix) in anchored(&item.members) {
        // 只有类型带成员；值与类型重名时，成员链接仍用原类型名。
        qualified.clear();
        qualified.push_str(&item.name);
        qualified.push('.');
        qualified.push_str(&suffix);
        write_declaration_html(out, member, module, 4, qualified);
        let member_end = qualified.len();
        for field in &member.members {
            qualified.push('.');
            qualified.push_str(&field.name);
            write_declaration_html(out, field, module, 5, qualified);
            qualified.truncate(member_end);
        }
    }
}

fn module_html(module: &DocModule, package: &str) -> String {
    page(&format!("{package} — {}", module.path), |html| {
        let path = esc(&module.path);
        write!(
            html,
            "<nav><a href=\"index.html\">{package}</a> › {path} › <a href=\"src/{path}.html\">源码</a></nav>\
             <h1>模块 <code>{path}</code></h1>"
        )
        .expect("写入 String 不会失败");
        render_docs(html, &module.docs, DocView::Body);
        if !module.items.is_empty() {
            html.push_str("<h2>公共项</h2><table>");
            let entries: Vec<_> = anchored(&module.items).collect();
            for (item, anchor) in &entries {
                write!(
                    html,
                    "<tr><td class=\"kind\">{}</td><td><a href=\"#i-{}\"><code>{}</code></a></td><td>",
                    item.kind,
                    esc(anchor),
                    esc(&item.name),
                )
                .expect("写入 String 不会失败");
                render_docs(html, &item.docs, DocView::Summary);
                html.push_str("</td></tr>");
            }
            html.push_str("</table>");
            let mut qualified = String::new();
            for (item, anchor) in entries {
                write_item_html(html, item, module, &anchor, &mut qualified);
            }
        }
    })
}

// 包目录固定占用 index.html；在大小写不敏感的文件系统上也要避开它。
fn module_page(path: &str) -> String {
    if path.eq_ignore_ascii_case("index") {
        format!("mod-{path}.html")
    } else {
        format!("{path}.html")
    }
}

fn index_html(package: &str, world: &DocWorld, relative: &Path) -> String {
    let root = "../".repeat(relative.components().count());
    page(&format!("{package} API 文档"), |html| {
        write!(
            html,
            "<nav><a href=\"{root}index.html\">所有包</a> › {0}</nav><h1>{0} API 文档</h1><table>",
            esc(package)
        )
        .expect("写入 String 不会失败");
        for module in &world.modules {
            write!(
                html,
                "<tr><td><a href=\"{}\"><code>{}</code></a></td><td>",
                esc(&module_page(&module.path)),
                esc(&module.path),
            )
            .expect("写入 String 不会失败");
            render_docs(html, &module.docs, DocView::Summary);
            html.push_str("</td></tr>");
        }
        html.push_str("</table>");
    })
}

// 使用编译会话已有的路径索引，避免为每个模块从头遍历全部内建和用户快照。
fn module_source<'a>(sources: &'a gugu_compiler::SourceMap, path: &str) -> Result<&'a str, String> {
    sources
        .file_id(path)
        .and_then(|file| sources.snapshot(file))
        .map(|snapshot| snapshot.content())
        .ok_or_else(|| format!("无法生成源码页：没有 `{path}` 对应的源码快照"))
}

fn source_html(module: &DocModule, package: &str, source: &str) -> String {
    page(&format!("{package} — {} 源码", module.path), |html| {
        // 直接写入最终页面，不单独拼出带锚点的行或整页正文。
        write!(
            html,
            "<nav><a href=\"../index.html\">{}</a> › <a href=\"../{}\">{}</a> › 源码</nav><div class=\"src\">",
            esc(package),
            esc(&module_page(&module.path)),
            esc(&module.path)
        )
        .expect("写入 String 不会失败");
        for (index, line) in source.lines().enumerate() {
            let number = index + 1;
            writeln!(
                html,
                "<span class=\"line\" id=\"L{number}\"><a class=\"l\" href=\"#L{number}\">{number}</a>{}</span>",
                esc(line)
            )
            .expect("写入 String 不会失败");
        }
        html.push_str("</div>");
    })
}

/// 编译按包进行，只保留页面而不保留每个包的完整编译结果。
/// 即便后面的包编译失败，之前成功的包也不能提前覆盖已有文档。
#[derive(Default)]
struct DocOutput {
    packages: Vec<(String, PathBuf)>,
    pages: Vec<TargetArtifact>,
    exit_code: i32,
}

impl DocOutput {
    fn add_page(&mut self, path: PathBuf, html: String) -> Result<(), String> {
        let page = TargetArtifact::new(path, html).map_err(|error| error.to_string())?;
        self.pages.push(page);
        Ok(())
    }

    fn collect(
        &mut self,
        name: String,
        relative: PathBuf,
        compilation: &Compilation,
    ) -> Result<(), String> {
        self.exit_code = self.exit_code.max(compilation.exit_code());
        if self.exit_code != 0 {
            return Ok(());
        }
        let Some(world) = compilation.docs() else {
            return Ok(());
        };
        for module in &world.modules {
            self.add_page(
                relative.join(module_page(&module.path)),
                module_html(module, &name),
            )?;
            let source = module_source(compilation.source_map(), &module.source_path)?;
            self.add_page(
                relative.join("src").join(format!("{}.html", module.path)),
                source_html(module, &name, source),
            )?;
        }
        self.add_page(
            relative.join("index.html"),
            index_html(&name, world, &relative),
        )?;
        self.packages.push((name, relative));
        Ok(())
    }

    fn publish(
        mut self,
        target_dir: &Path,
        format: OutputFormat,
    ) -> Result<Vec<(String, PathBuf)>, i32> {
        if self.exit_code != 0 {
            return Err(self.exit_code);
        }
        self.add_page("index.html".into(), overview_html(&self.packages))
            .map_err(|error| crate::commands::fail(format, 2, error))?;
        TargetView::new(target_dir)
            .materialize("doc", &self.pages)
            .map_err(|error| crate::commands::fail(format, 2, error))?;
        Ok(self.packages)
    }
}

/// 包路径相对于文档根目录，与 --target-dir 的取值无关。
fn overview_html(packages: &[(String, PathBuf)]) -> String {
    page("Gugu API 文档", |html| {
        html.push_str("<h1>Gugu API 文档</h1><table>");
        for (name, dir) in packages {
            let relative = dir.join("index.html");
            write!(
                html,
                "<tr><td><a href=\"{}\"><code>{}</code></a></td></tr>",
                esc(&relative.display().to_string().replace('\\', "/")),
                esc(name),
            )
            .expect("写入 String 不会失败");
        }
        html.push_str("</table>");
    })
}

#[cfg(target_os = "macos")]
fn open_browser(path: &Path) -> bool {
    std::process::Command::new("open").arg(path).spawn().is_ok()
}

#[cfg(target_os = "windows")]
fn open_browser(path: &Path) -> bool {
    std::process::Command::new("cmd")
        .args(["/C", "start", ""])
        .arg(path)
        .spawn()
        .is_ok()
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn open_browser(path: &Path) -> bool {
    std::process::Command::new("xdg-open")
        .arg(path)
        .spawn()
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inline_html(text: &str) -> String {
        let mut out = String::new();
        write_inline_html(&mut out, text);
        out
    }

    fn docs_html(docs: &str) -> String {
        let mut out = String::new();
        render_docs(&mut out, docs, DocView::Body);
        out
    }

    fn summary_html(docs: &str) -> String {
        let mut out = String::new();
        render_docs(&mut out, docs, DocView::Summary);
        out
    }

    #[test]
    fn explicit_doc_targets_do_not_fall_back_or_ignore_features() {
        use gugu_compiler::TargetKind;
        let temp = doc_target_fixture();
        let root = temp.path();
        let project = Project::discover(root).unwrap();
        let package = project.current_package().unwrap();
        assert!(doc_target(package, &[], &TargetSelection::Lib).is_err());
        assert_eq!(
            doc_target(package, &[], &TargetSelection::DefaultBuild)
                .unwrap()
                .name(),
            "tool"
        );
        fs::create_dir(root.join("src")).unwrap();
        fs::write(root.join("src/lib.gg"), "").unwrap();
        let project = Project::discover(root).unwrap();
        let package = project.current_package().unwrap();
        let requested = TargetSelection::Bin(Some("bonus".into()));
        let all = ["extra".to_owned()];
        assert_eq!(
            doc_target(package, &all, &TargetSelection::DefaultBuild)
                .unwrap()
                .kind(),
            TargetKind::Lib
        );
        assert_eq!(
            doc_target(package, &[], &TargetSelection::Bin(None))
                .unwrap()
                .name(),
            "tool"
        );
        assert!(doc_target(package, &[], &requested).is_err());
        assert!(doc_target(package, &all, &TargetSelection::Bin(None)).is_err());
        assert_eq!(
            doc_target(package, &all, &requested).unwrap().name(),
            "bonus"
        );
    }

    fn doc_target_fixture() -> tempfile::TempDir {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::write(
            root.join("gugu.toml"),
            r#"[package]
name = "app"
auto-bins = false
[features]
extra = []
[[bin]]
name = "tool"
path = "tool.gg"
[[bin]]
name = "bonus"
path = "bonus.gg"
required-features = ["extra"]
"#,
        )
        .unwrap();
        for file in ["tool.gg", "bonus.gg"] {
            fs::write(root.join(file), "fn main() {}\n").unwrap();
        }
        temp
    }

    #[test]
    fn dependency_pages_skip_unselected_members_and_match_the_full_package_id() {
        use gugu_compiler::{PackageId, Version};
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::write(
            root.join("gugu.toml"),
            "[workspace]\nmembers = [\"app\", \"core\"]\n",
        )
        .unwrap();
        for member in ["app", "core"] {
            let dir = root.join(member);
            fs::create_dir_all(dir.join("src")).unwrap();
            fs::write(
                dir.join("gugu.toml"),
                format!("[package]\nname = \"{member}\"\n"),
            )
            .unwrap();
            fs::write(dir.join("src/lib.gg"), "").unwrap();
        }
        let project = Project::discover(root.join("app")).unwrap();
        let locked = |source| LockedPackage {
            id: PackageId::new("core", Version::new(1, 0, 0), source),
            checksum: None,
            dependencies: Vec::new(),
            features: BTreeMap::new(),
        };
        let member = locked(PackageSource::Path {
            path: "core".into(),
        });
        let remote = locked(PackageSource::Registry {
            registry: "public".into(),
        });
        let local = locked(PackageSource::Path {
            path: "../core".into(),
        });
        let lock = LockGraph {
            version: 1,
            packages: vec![member, remote, local],
        };
        let input = |index: usize, bytes: &[u8]| {
            let files =
                PackageFiles::new(BTreeMap::from([("src/lib.gg".into(), bytes.to_vec())])).unwrap();
            DependencyInput::new(lock.packages[index].id.clone(), files)
        };
        let inputs = [
            input(2, b"local"),
            input(1, b"registry"),
            input(0, b"member"),
        ];
        let pages = external_doc_inputs(&project, &lock, &inputs).unwrap();
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[0].1.files()["src/lib.gg"], b"registry");
        assert_eq!(pages[1].1.files()["src/lib.gg"], b"local");
        assert!(external_doc_inputs(&project, &lock, &inputs[1..]).is_err());
    }

    #[test]
    fn failed_package_keeps_previous_pages_and_creates_no_new_ones() {
        let compiler = Compiler::with_artifacts(&EMBEDDED_ARTIFACTS);
        let compile = |source| {
            compiler.compile_sema_for_test(CompileRequest::single_file(
                "main.gg",
                source,
                TargetName::X86_64Linux,
            ))
        };
        let valid = compile("//! App.\nfn main() {}\n");
        assert!(valid.is_success());
        let invalid = compile("fn main() { missing() }\n");
        assert_eq!(invalid.exit_code(), 1);

        let target = tempfile::tempdir().unwrap();
        let root = target.path().join("doc");
        let format = OutputFormat::JsonDiagnosticShort;
        let partial = || {
            let mut output = DocOutput::default();
            output.collect("app".into(), "app".into(), &valid).unwrap();
            output
        };
        let mut fresh = partial();
        fresh
            .collect("other".into(), "other".into(), &invalid)
            .unwrap();
        assert_eq!(fresh.publish(target.path(), format), Err(1));
        assert!(!root.exists());

        let mut retry = partial();
        fs::create_dir_all(root.join("app")).unwrap();
        fs::write(root.join("index.html"), "旧总览").unwrap();
        fs::write(root.join("app/main.html"), "旧页面").unwrap();
        retry
            .collect("dep".into(), "deps/dep".into(), &invalid)
            .unwrap();
        assert_eq!(retry.publish(target.path(), format), Err(1));
        assert_eq!(
            fs::read_to_string(root.join("index.html")).unwrap(),
            "旧总览"
        );
        assert_eq!(
            fs::read_to_string(root.join("app/main.html")).unwrap(),
            "旧页面"
        );
        assert!(!root.join("app/src").exists());
    }

    #[test]
    fn warnings_allow_publication_and_index_modules_keep_their_own_page() {
        let compiler = Compiler::with_artifacts(&EMBEDDED_ARTIFACTS);
        let compilation = compiler.compile_sema_for_test(CompileRequest::single_file(
            "index.gg",
            "pub fn answer() int = 42\nfn main() {}\n",
            TargetName::X86_64Linux,
        ));
        assert!(compilation.is_success());
        assert!(
            !compilation.diagnostics().items().is_empty(),
            "应有缺少文档警告"
        );
        let target = tempfile::tempdir().unwrap();
        let root = target.path().join("doc");
        let mut output = DocOutput::default();
        output
            .collect("app".into(), "app".into(), &compilation)
            .unwrap();
        output.publish(target.path(), OutputFormat::Json).unwrap();
        assert_eq!(module_page("Index"), "mod-Index.html");
        for (path, text) in [
            ("index.html", "app/index.html"),
            ("app/index.html", r#"href="mod-index.html""#),
            ("app/mod-index.html", r#"href="src/index.html""#),
            ("app/mod-index.html", r#"href="src/index.html#L1""#),
            ("app/src/index.html", r#"href="../mod-index.html""#),
        ] {
            assert!(
                fs::read_to_string(root.join(path)).unwrap().contains(text),
                "{path}"
            );
        }
    }

    #[test]
    fn only_full_json_reports_the_generated_package_list() {
        let dir = Path::new("manual");
        let written = [
            ("core".into(), dir.join("core")),
            ("app".into(), dir.join("app")),
        ];
        assert_eq!(
            generated_payload(OutputFormat::Json, dir, &written),
            Some(json!({ "dir": "manual", "packages": ["core", "app"] }))
        );
        for format in [OutputFormat::Text, OutputFormat::JsonDiagnosticShort] {
            assert_eq!(generated_payload(format, dir, &written), None);
        }
    }

    #[test]
    fn html_text_escaping_borrows_plain_text_and_encodes_each_marker_once() {
        let expected = |text: &str| {
            text.replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
                .replace('"', "&quot;")
        };
        for text in ["", "plain", "茶🍊e\u{301}", "'` /\\\n\r\t\0"] {
            assert!(matches!(esc(text), Cow::Borrowed(value) if value == text));
        }
        let plain = "茶🍊".repeat(64);
        assert!(matches!(esc(&plain), Cow::Borrowed(value) if value == plain));
        assert_eq!(esc("&<>\""), "&amp;&lt;&gt;&quot;");
        assert_eq!(esc("&amp; &lt; &#34;"), "&amp;amp; &amp;lt; &amp;#34;");
        let chunks = ["", "tea", "茶🍊", "&", "<", ">", "\"", "e\u{301}"];
        for left in chunks {
            for middle in chunks {
                for right in chunks {
                    let text = format!("{left}{middle}{right}");
                    assert_eq!(esc(&text), expected(&text), "{text:?}");
                }
            }
        }
        for length in [0, 1, 15, 16, 31, 32, 63, 64] {
            let prefix = "é".repeat(length);
            for marker in ['&', '<', '>', '"'] {
                let text = format!("{prefix}{marker}茶🍊{marker}{prefix}");
                assert_eq!(esc(&text), expected(&text), "{text:?}");
            }
        }
    }

    #[test]
    fn inline_code_keeps_matched_delimiters_separate_from_fenced_examples() {
        assert_eq!(
            docs_html("调用 `sum(a, b)`，返回 `a < b && c > d`。"),
            "<p>调用 <code>sum(a, b)</code>，返回 <code>a &lt; b &amp;&amp; c &gt; d</code>。</p>"
        );
        assert_eq!(inline_html("``x`y`` 与 `z"), "<code>x`y</code> 与 `z");
        assert_eq!(
            inline_html("孤立 `，再用 ``x``"),
            "孤立 `，再用 <code>x</code>"
        );
        assert_eq!(
            docs_html("plain\nnext\n\n`z`"),
            "<p>plain next</p><p><code>z</code></p>"
        );
        assert_eq!(
            docs_html("```gugu\n`x`\n```"),
            "<pre><code>`x`\n</code></pre>"
        );
    }

    #[test]
    fn inline_code_keeps_suffix_rules_after_direct_pairs() {
        assert_eq!(
            inline_html("`a` ``b`` 孤立 `，之后 ``茶🍊 & x``，末尾 ```"),
            "<code>a</code> <code>b</code> 孤立 `，之后 <code>茶🍊 &amp; x</code>，末尾 ```"
        );
        assert_eq!(
            inline_html("`a` 段 ``x`y`` 末尾 `"),
            "<code>a</code> 段 <code>x`y</code> 末尾 `"
        );
    }

    #[test]
    fn doc_fragments_append_without_changing_surrounding_html() {
        let docs = "  ````text\r\n  a & b\r\n  ````\r\n\r\n  读 `left\r\n  + right` 🍊\r\n\r\n继续 < 行。\r\n第二行。\r\n\r\n单行 &amp;。";
        let mut page = String::from("<section>");
        render_docs(&mut page, docs, DocView::Body);
        page.push_str("</section><td>");
        render_docs(&mut page, docs, DocView::Summary);
        page.push_str("</td><td>");
        render_docs(&mut page, "```text\n仅示例。\n```", DocView::Summary);
        page.push_str("</td>");
        assert_eq!(
            page,
            "<section><pre><code>  a &amp; b\n</code></pre><p>读 <code>left + right</code> 🍊</p><p>继续 &lt; 行。 第二行。</p><p>单行 &amp;amp;。</p></section><td>读 <code>left + right</code> 🍊</td><td></td>"
        );
    }

    #[test]
    fn fenced_examples_keep_shorter_markers_and_require_a_standalone_closer() {
        assert_eq!(
            docs_html("前言\n  ````text\n```gugu\na < b && `c`\n\n```\n  `````  \n后续 `ok`"),
            "<p>前言</p><pre><code>```gugu\na &lt; b &amp;&amp; `c`\n\n```\n</code></pre><p>后续 <code>ok</code></p>"
        );
        assert_eq!(
            docs_html("```\n``` 不是闭栏\n````text\n```\t\n正文"),
            "<pre><code>``` 不是闭栏\n````text\n</code></pre><p>正文</p>"
        );
        assert_eq!(
            docs_html("````text\n```\n未闭合"),
            "<pre><code>```\n未闭合\n</code></pre>"
        );
        assert_eq!(
            docs_html("```x`y``` 与 `z`"),
            "<p><code>x`y</code> 与 <code>z</code></p>"
        );
    }

    #[test]
    fn summaries_keep_the_first_prose_paragraph_and_skip_examples() {
        let docs = "\n  ````text\r\n```gugu\r\n\n```\n````\n\n计算 `a\n + b` & c\n\n后续";
        let module = DocModule {
            path: "lib".into(),
            source_path: "src/lib.gg".into(),
            docs: docs.into(),
            items: vec![DocItem {
                name: "N".into(),
                kind: "const",
                signature: "pub const N: int".into(),
                docs: docs.into(),
                source_path: "src/lib.gg".into(),
                line: 1,
                members: Vec::new(),
            }],
        };
        let page = module_html(&module, "math");
        let index = index_html(
            "math",
            &DocWorld {
                modules: vec![module],
            },
            Path::new("math"),
        );
        let cell = "<td>计算 <code>a + b</code> &amp; c</td>";
        assert!(index.contains(cell));
        assert!(page.contains(cell));
        assert!(!index.contains("后续"));
        assert_eq!(page.matches("<p>后续</p>").count(), 2);
        assert_eq!(summary_html("第一段\n```\n示例\n```\n第二段"), "第一段");
        assert_eq!(
            summary_html("```x`y``` 与 `z`"),
            "<code>x`y</code> 与 <code>z</code>"
        );
        for docs in ["", "  \n", "```text\n示例\n```", "````\n```\n未闭合"] {
            assert!(summary_html(docs).is_empty(), "{docs:?}");
        }
    }

    #[test]
    fn module_and_member_headings_keep_shareable_fragment_links() {
        let field = DocItem {
            name: "value".to_owned(),
            kind: "field",
            signature: "pub value: int".to_owned(),
            docs: "当前 `value`。".to_owned(),
            source_path: "src/lib.gg".into(),
            line: 3,
            members: Vec::new(),
        };
        let method = DocItem {
            kind: "method",
            signature: "impl Count { pub fn value(self: &Self) int }".to_owned(),
            docs: "读取当前值。".to_owned(),
            line: 7,
            ..field.clone()
        };
        let module = DocModule {
            path: "lib".to_owned(),
            docs: "计数 `Count`。".to_owned(),
            source_path: "src/lib.gg".into(),
            items: vec![DocItem {
                name: "Count".to_owned(),
                kind: "struct",
                signature: "pub struct Count".to_owned(),
                docs: "保存 `int`。".to_owned(),
                source_path: "src/lib.gg".into(),
                line: 1,
                members: vec![field, method],
            }],
        };
        let page = module_html(&module, "math");
        assert_eq!(page.matches("保存 <code>int</code>。").count(), 2);
        assert!(page.contains("当前 <code>value</code>。"));
        assert_eq!(page.matches("href=\"#i-Count\"").count(), 2);
        assert!(page.contains("id=\"i-Count.value\""));
        assert!(page.contains("href=\"#i-Count.value\""));
        assert!(page.contains("href=\"src/lib.html#L3\""));
        assert!(page.contains("id=\"i-Count.value-2\""));
        assert!(page.contains("href=\"#i-Count.value-2\""));
        assert!(page.contains("href=\"src/lib.html#L7\""));
    }

    #[test]
    fn same_named_type_and_value_have_separate_links_but_keep_member_anchors() {
        let item = |kind, name: &str, line, members| DocItem {
            name: name.to_owned(),
            kind,
            signature: name.to_owned(),
            docs: String::new(),
            source_path: "src/lib.gg".into(),
            line,
            members,
        };
        let field = item("field", "value", 4, vec![]);
        let module = DocModule {
            path: "lib".to_owned(),
            docs: String::new(),
            source_path: "src/lib.gg".into(),
            items: vec![
                item("fn", "Count", 1, vec![]),
                item("struct", "Count", 3, vec![field]),
            ],
        };
        let page = module_html(&module, "math");
        let (table, details) = page.split_once("</table>").unwrap();
        for (anchor, line) in [("Count", 1), ("Count-2", 3)] {
            let link = format!(r##"href="#i-{anchor}"><code>Count</code>"##);
            assert_eq!(table.matches(&link).count(), 1);
            assert_eq!(details.matches(&link).count(), 1);
            let id = format!(r#"id="i-{anchor}""#);
            assert_eq!(details.matches(&id).count(), 1);
            let (_, start) = details.split_once(&id).unwrap();
            let (heading, _) = start.split_once("</h3>").unwrap();
            assert!(heading.contains(&format!("src/lib.html#L{line}\"")));
        }
        assert!(details.contains("id=\"i-Count.value\""));
    }

    #[test]
    fn record_variant_fields_link_back_to_their_own_source_lines() {
        let item = |kind, name: &str, line, members| DocItem {
            name: name.to_owned(),
            kind,
            signature: name.to_owned(),
            docs: String::new(),
            source_path: "src/lib.gg".into(),
            line,
            members,
        };
        let variants = vec![
            item(
                "variant",
                "First",
                2,
                vec![item("field", "code", 3, vec![])],
            ),
            item("variant", "Last", 5, vec![item("field", "code", 6, vec![])]),
        ];
        let module = DocModule {
            path: "lib".to_owned(),
            docs: String::new(),
            source_path: "src/lib.gg".into(),
            items: vec![item("enum", "Entry", 1, variants)],
        };
        let page = module_html(&module, "example");
        for (variant, line) in [("First", 3), ("Last", 6)] {
            let id = format!("i-Entry.{variant}.code");
            assert_eq!(page.matches(&format!("id=\"{id}\"")).count(), 1);
            let (_, rest) = page.split_once(&format!("<h5 id=\"{id}\">")).unwrap();
            let (heading, _) = rest.split_once("</h5>").unwrap();
            assert!(heading.contains(&format!("href=\"#{id}\"")));
            assert!(heading.contains(&format!("href=\"src/lib.html#L{line}\"")));
        }
    }

    #[test]
    fn qualified_anchors_reset_between_fields_members_and_types() {
        let item = |kind, name: &str, line, members| DocItem {
            kind,
            name: name.into(),
            line,
            members,
            signature: name.into(),
            source_path: "src/lib.gg".into(),
            docs: String::new(),
        };
        let first_fields = vec![
            item("field", "长编号", 3, vec![]),
            item("field", "短", 4, vec![]),
        ];
        let variants = vec![
            item("variant", "记录", 2, first_fields),
            item("variant", "记录", 5, vec![item("field", "短", 6, vec![])]),
            item("variant", "A", 7, vec![]),
        ];
        let page = module_html(
            &DocModule {
                path: "lib".into(),
                docs: String::new(),
                source_path: "src/lib.gg".into(),
                items: vec![
                    item("enum", "消息", 1, variants),
                    item("struct", "B", 8, vec![item("field", "xy", 9, vec![])]),
                ],
            },
            "example",
        );
        for (level, anchor, line) in [
            (5, "消息.记录.长编号", 3),
            (5, "消息.记录.短", 4),
            (4, "消息.记录-2", 5),
            (5, "消息.记录-2.短", 6),
            (4, "消息.A", 7),
            (4, "B.xy", 9),
        ] {
            let start = format!("<h{level} id=\"i-{anchor}\">");
            assert_eq!(page.matches(&start).count(), 1, "{anchor}");
            let (_, tail) = page.split_once(&start).unwrap();
            let (heading, _) = tail.split_once(&format!("</h{level}>")).unwrap();
            assert!(heading.contains(&format!("href=\"#i-{anchor}\"")));
            assert!(heading.contains(&format!("href=\"src/lib.html#L{line}\"")));
        }
    }

    #[test]
    fn module_navigation_reaches_the_source_without_public_items_or_line_anchors() {
        for path in ["index", "Index", "math.vector"] {
            let module = DocModule {
                path: path.into(),
                docs: String::new(),
                source_path: format!("src/{path}.gg"),
                items: Vec::new(),
            };
            let api = module_html(&module, "geometry");
            assert!(api.contains(&format!(r#"href="src/{path}.html">源码</a>"#)));
            let source = source_html(&module, "geometry", "");
            assert!(!source.contains(r#"id="L1""#));
            assert!(source.contains(&format!(r#"href="../{}">{path}</a>"#, module_page(path))));
        }
    }

    #[test]
    fn source_pages_resolve_full_logical_paths_and_distinguish_empty_from_absent() {
        use gugu_compiler::{SourceMap, SourceSnapshot};
        let sources = SourceMap::new(vec![
            SourceSnapshot::from_str("src/right/item.gg", "//! 乙。\n").unwrap(),
            SourceSnapshot::from_str("src/empty.gg", "").unwrap(),
            SourceSnapshot::from_str("src/left/item.gg", "//! 甲。\r\n").unwrap(),
        ])
        .unwrap();
        assert_eq!(
            module_source(&sources, "src/left/item.gg").unwrap(),
            "//! 甲。\r\n"
        );
        assert_eq!(
            module_source(&sources, "src/right/item.gg").unwrap(),
            "//! 乙。\n"
        );
        assert_eq!(module_source(&sources, "src/empty.gg").unwrap(), "");
        let error = module_source(&sources, "src/other/item.gg").unwrap_err();
        assert!(error.contains("src/other/item.gg"));
    }

    #[test]
    fn source_rows_preserve_blank_lines_and_final_line_anchors() {
        let module = DocModule {
            path: "math.vector".into(),
            docs: String::new(),
            source_path: "src/math/vector.gg".into(),
            items: Vec::new(),
        };
        let render = |source| source_html(&module, "geometry", source);
        let mixed = render("  茶 &amp; <> \"\r\n\r\n尾");
        let (_, rows) = mixed.split_once("<div class=\"src\">").unwrap();
        assert_eq!(
            rows,
            concat!(
                "<span class=\"line\" id=\"L1\"><a class=\"l\" href=\"#L1\">1</a>  茶 &amp;amp; &lt;&gt; &quot;</span>\n",
                "<span class=\"line\" id=\"L2\"><a class=\"l\" href=\"#L2\">2</a></span>\n",
                "<span class=\"line\" id=\"L3\"><a class=\"l\" href=\"#L3\">3</a>尾</span>\n",
                "</div></body></html>",
            )
        );
        assert_eq!(render("尾"), render("尾\n"));
        assert_eq!(render("尾\r\n"), render("尾\n"));
        assert_eq!(render("\n\r\n").matches("class=\"line\"").count(), 2);
    }

    #[test]
    fn source_navigation_returns_to_the_module_and_package_above_src() {
        let module = DocModule {
            path: "math.vector".into(),
            docs: String::new(),
            source_path: "src/math/vector.gg".into(),
            items: Vec::new(),
        };
        let source = source_html(&module, "geometry", "//! 向量。\n\npub fn size() int = 2\n");
        assert!(source.contains(r#"href="../math.vector.html">math.vector</a>"#));
        assert!(source.contains(r#"href="../index.html">geometry</a>"#));
        assert!(!source.contains(r#"href="math.vector.html""#));
        assert!(source.contains(r#"id="L3""#));
        for line in 1..=3 {
            assert!(source.contains(&format!("href=\"#L{line}\">{line}</a>")));
        }
    }

    #[test]
    fn overview_links_only_the_supplied_package_indexes_in_order() {
        let empty = overview_html(&[]);
        assert_eq!(
            empty.split_once("<body>").unwrap().1,
            "<h1>Gugu API 文档</h1><table></table></body></html>",
        );
        let packages = [
            ("work/zebra".into(), PathBuf::from("work_zebra")),
            ("atlas".into(), PathBuf::from("atlas")),
            (
                "acme/extra@1.2.0 (path+support/extra)".into(),
                PathBuf::from("deps").join("acme_extra_1.2.0"),
            ),
        ];
        let overview = overview_html(&packages);
        assert_eq!(
            overview.split_once("<body>").unwrap().1,
            concat!(
                "<h1>Gugu API 文档</h1><table>",
                "<tr><td><a href=\"work_zebra/index.html\"><code>work/zebra</code></a></td></tr>",
                "<tr><td><a href=\"atlas/index.html\"><code>atlas</code></a></td></tr>",
                "<tr><td><a href=\"deps/acme_extra_1.2.0/index.html\"><code>acme/extra@1.2.0 (path+support/extra)</code></a></td></tr>",
                "</table></body></html>",
            ),
        );
    }

    #[test]
    fn package_navigation_returns_to_the_same_root_for_members_and_dependencies() {
        for (relative, target) in [
            ("geometry", "../index.html"),
            ("deps/geometry_0.1.0", "../../index.html"),
        ] {
            let page = index_html("geometry", &DocWorld::default(), Path::new(relative));
            assert!(page.contains(&format!(r#"href="{target}">所有包</a>"#)));
        }
    }
}
