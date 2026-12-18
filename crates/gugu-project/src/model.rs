use std::{fmt, path::PathBuf};

use super::error::ProjectError;

/// Gugu package 中的 target 种类。
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum TargetKind {
    /// 普通库 target。
    Lib,
    /// 可执行 bin target。
    Bin,
    /// 测试 target。
    Test,
    /// benchmark target。
    Bench,
    /// 示例可执行 target。
    Example,
    /// 只在 host 图执行的 build task。
    Build,
}

impl fmt::Display for TargetKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::Lib => "lib",
            Self::Bin => "bin",
            Self::Test => "test",
            Self::Bench => "bench",
            Self::Example => "example",
            Self::Build => "build",
        };
        formatter.write_str(name)
    }
}

/// 自动发现 target 的选择器。
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TargetSelection {
    /// 选择 package 的默认 build 集合：lib 和所有 bin。
    DefaultBuild,
    /// 选择 lib target。
    Lib,
    /// 选择一个指定名称的 bin target。
    Bin(Option<String>),
    /// 指定名称时选择 test target，否则选择 lib 与全部 test target。
    Test(Option<String>),
    /// 指定名称时选择 bench target，否则选择 lib、test 与全部 bench target。
    Bench(Option<String>),
    /// 选择 example target，可选名称。
    Example(Option<String>),
    /// 选择所有用户 target。
    All,
}

/// 已发现且路径已校验的 target。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Target {
    kind: TargetKind,
    name: String,
    entry: PathBuf,
    source_root: PathBuf,
    required_features: Vec<String>,
    harness: bool,
}

impl Target {
    /// 由已解析的 manifest 字段构造 target；driver 与测试可绕过 workspace 发现直接构造。
    pub fn new(
        kind: TargetKind,
        name: String,
        entry: PathBuf,
        source_root: PathBuf,
        required_features: Vec<String>,
        harness: bool,
    ) -> Self {
        Self {
            kind,
            name,
            entry,
            source_root,
            required_features,
            harness,
        }
    }

    /// 返回 target 种类。
    pub fn kind(&self) -> TargetKind {
        self.kind
    }

    /// 返回 target 名称。
    pub fn name(&self) -> &str {
        &self.name
    }

    /// 返回已规范化的入口路径。
    pub fn entry(&self) -> &std::path::Path {
        &self.entry
    }

    /// 返回 target 的源码根路径。
    pub fn source_root(&self) -> &std::path::Path {
        &self.source_root
    }

    /// 返回 target 所需 feature。
    pub fn required_features(&self) -> &[String] {
        &self.required_features
    }

    /// 返回 test/bench 是否使用内建 harness。
    pub fn harness(&self) -> bool {
        self.harness
    }

    /// 判断该 target 的 required-features 是否全部被启用。
    pub fn features_enabled(&self, enabled_features: &[String]) -> bool {
        self.missing_features(enabled_features).next().is_none()
    }

    fn missing_features<'a>(
        &'a self,
        enabled_features: &'a [String],
    ) -> impl Iterator<Item = &'a String> {
        self.required_features
            .iter()
            .filter(move |feature| !enabled_features.contains(feature))
    }

    /// 判断该 target 是否只属于 host graph。
    pub fn is_host_target(&self) -> bool {
        self.kind == TargetKind::Build
    }
}

/// 已发现的 package。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Package {
    root: PathBuf,
    manifest: PathBuf,
    owner: Option<String>,
    name: String,
    version: String,
    readme: Option<String>,
    default_run: Option<String>,
    declared_features: Vec<String>,
    targets: Vec<Target>,
}

impl Package {
    /// 由已解析的 manifest 字段构造 package；driver 与测试可绕过 workspace 发现直接构造。
    pub fn new(
        root: PathBuf,
        manifest: PathBuf,
        owner: Option<String>,
        name: String,
        version: String,
        declared_features: Vec<String>,
        targets: Vec<Target>,
    ) -> Self {
        Self {
            root,
            manifest,
            owner,
            name,
            version,
            readme: None,
            default_run: None,
            declared_features,
            targets,
        }
    }

    /// 返回 package 根目录。
    pub fn root(&self) -> &std::path::Path {
        &self.root
    }

    /// 返回清单路径。
    pub fn manifest(&self) -> &std::path::Path {
        &self.manifest
    }

    /// 返回可选 owner。
    pub fn owner(&self) -> Option<&str> {
        self.owner.as_deref()
    }

    /// 返回 package 短名。
    pub fn name(&self) -> &str {
        &self.name
    }

    /// 返回 package 版本；未填写时为 `0.0.0`。
    pub fn version(&self) -> &str {
        &self.version
    }

    pub(crate) fn with_readme(mut self, readme: Option<String>) -> Self {
        self.readme = readme;
        self
    }

    /// 清单显式声明的包内说明文件，按当前包根解析。
    pub fn readme(&self) -> Option<&str> {
        self.readme
            .as_deref()
            .map(|path| path.trim_start_matches("./"))
    }

    pub(crate) fn with_default_run(mut self, default_run: Option<String>) -> Self {
        self.default_run = default_run;
        self
    }

    /// 项目发现时清单显式指定的默认 bin 名，不含唯一 bin 的隐式选择。
    pub fn default_run(&self) -> Option<&str> {
        self.default_run.as_deref()
    }

    /// 返回规范 package 身份；没有 owner 时只有短名。
    pub fn package_name(&self) -> String {
        match &self.owner {
            Some(owner) => format!("{owner}/{}", self.name),
            None => self.name.clone(),
        }
    }

    /// 比较规范 package 名，不拼接临时字符串。有 owner 的包不匹配裸短名。
    #[inline]
    pub fn has_package_name(&self, name: &str) -> bool {
        match self.owner() {
            Some(owner) => {
                name.strip_prefix(owner)
                    .and_then(|suffix| suffix.strip_prefix('/'))
                    == Some(self.name())
            }
            None => name == self.name(),
        }
    }

    /// 返回 package 的全部已发现 target。
    pub fn targets(&self) -> &[Target] {
        &self.targets
    }

    /// 返回可选的 feature 名，包括 default 和未被 dep: 隐藏的隐式依赖别名。
    pub fn declared_features(&self) -> &[String] {
        &self.declared_features
    }

    /// 按选择器返回 target。
    pub fn select_targets(
        &self,
        selection: &TargetSelection,
    ) -> Result<Vec<&Target>, ProjectError> {
        self.select_targets_in(selection, &[])
    }

    /// 按选择器与启用的 feature 返回 target。
    pub fn select_targets_in(
        &self,
        selection: &TargetSelection,
        enabled_features: &[String],
    ) -> Result<Vec<&Target>, ProjectError> {
        // 例如 --all-features，启用列表可能正好是完整声明列表。
        if enabled_features != self.declared_features.as_slice()
            && let Some(feature) = enabled_features
                .iter()
                .find(|feature| !self.declared_features.contains(*feature))
        {
            return Err(ProjectError::UnknownFeature {
                package: self.package_name(),
                feature: feature.clone(),
            });
        }
        let targets = match selection {
            TargetSelection::DefaultBuild => self
                .targets
                .iter()
                .filter(|target| matches!(target.kind, TargetKind::Lib | TargetKind::Bin))
                .filter(|target| target.features_enabled(enabled_features))
                .collect(),
            TargetSelection::Lib => self.named_targets(TargetKind::Lib, None, enabled_features)?,
            TargetSelection::Bin(name) => {
                self.named_targets(TargetKind::Bin, name.as_deref(), enabled_features)?
            }
            TargetSelection::Test(None) | TargetSelection::Bench(None) => self
                .targets
                .iter()
                .filter(|target| {
                    matches!(target.kind, TargetKind::Lib | TargetKind::Test)
                        || (matches!(selection, TargetSelection::Bench(None))
                            && target.kind == TargetKind::Bench)
                })
                .filter(|target| target.features_enabled(enabled_features))
                .collect(),
            TargetSelection::Test(Some(name)) => {
                self.named_targets(TargetKind::Test, Some(name), enabled_features)?
            }
            TargetSelection::Bench(Some(name)) => {
                self.named_targets(TargetKind::Bench, Some(name), enabled_features)?
            }
            TargetSelection::Example(name) => {
                self.named_targets(TargetKind::Example, name.as_deref(), enabled_features)?
            }
            TargetSelection::All => self
                .targets
                .iter()
                .filter(|target| target.kind != TargetKind::Build)
                .filter(|target| target.features_enabled(enabled_features))
                .collect(),
        };
        Ok(targets)
    }

    fn named_targets(
        &self,
        kind: TargetKind,
        name: Option<&str>,
        enabled_features: &[String],
    ) -> Result<Vec<&Target>, ProjectError> {
        let mut matching = self
            .targets
            .iter()
            .filter(|target| target.kind == kind && name.is_none_or(|name| target.name == name));
        let targets = matching
            .clone()
            .filter(|target| target.features_enabled(enabled_features))
            .collect::<Vec<_>>();
        if targets.is_empty() {
            if let Some(name) = name
                && let Some(target) = matching.next()
            {
                return Err(ProjectError::TargetRequiresFeatures {
                    package: self.package_name(),
                    kind,
                    name: name.to_owned(),
                    missing: target.missing_features(enabled_features).cloned().collect(),
                });
            }
            return Err(ProjectError::TargetSelection {
                package: self.package_name(),
                kind,
                name: name.map(str::to_owned),
            });
        }
        Ok(targets)
    }
}

/// workspace 根和其 package 集合。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Workspace {
    root: PathBuf,
    default_members: Vec<PathBuf>,
}

impl Workspace {
    pub(crate) fn new(root: PathBuf, default_members: Vec<PathBuf>) -> Self {
        Self {
            root,
            default_members,
        }
    }

    /// 返回 workspace 根目录。
    pub fn root(&self) -> &std::path::Path {
        &self.root
    }

    /// 返回默认选择的 package 根目录。
    pub fn default_members(&self) -> &[PathBuf] {
        &self.default_members
    }
}
