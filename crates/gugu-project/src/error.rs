use std::{fmt, path::PathBuf};

use super::model::TargetKind;

/// 项目清单、workspace、target 或依赖解析失败。
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProjectError {
    /// 未发现清单。
    ManifestNotFound {
        /// 查找起点。
        start: PathBuf,
    },
    /// 文件系统操作失败。
    Io {
        /// 触发失败的路径。
        path: PathBuf,
        /// 底层错误消息。
        message: String,
    },
    /// TOML 或清单核心字段无效。
    InvalidManifest {
        /// 清单路径。
        path: PathBuf,
        /// 无效原因。
        message: String,
    },
    /// workspace 成员不满足根目录约束。
    WorkspaceMember {
        /// 成员路径。
        path: PathBuf,
        /// workspace 根目录。
        workspace: PathBuf,
    },
    /// 自动 target 或入口无效。
    TargetDiscovery {
        /// package 清单路径。
        package: PathBuf,
        /// 无效原因。
        message: String,
    },
    /// package 选择不存在。
    PackageSelection {
        /// 请求的 package 名称。
        requested: String,
    },
    /// package 短名存在歧义。
    AmbiguousPackage {
        /// 请求的 package 名称。
        requested: String,
    },
    /// 没有符合选择条件的 target。
    TargetSelection {
        /// 所属 package。
        package: String,
        /// 请求的 target 种类。
        kind: TargetKind,
        /// 请求的 target 名称。
        name: Option<String>,
    },
    /// 显式点名的 target 存在，但未启用它要求的 feature。
    TargetRequiresFeatures {
        /// 所属 package。
        package: String,
        /// 请求的 target 种类。
        kind: TargetKind,
        /// 请求的 target 名称。
        name: String,
        /// 尚未启用的 feature。
        missing: Vec<String>,
    },
    /// 启用了 package 未声明的 feature。
    UnknownFeature {
        /// 所属 package。
        package: String,
        /// 未知 feature 名。
        feature: String,
    },
    /// 锁文件读取、编码或一致性校验失败。
    Lockfile {
        /// 锁文件路径。
        path: PathBuf,
        /// 稳定错误说明。
        message: String,
    },
    /// 当前 registry 身份下没有目标包的任何候选。
    MissingRegistryPackage {
        /// 依赖的规范包名。
        package: String,
        /// 清单请求的版本约束。
        requirement: String,
    },
    /// 依赖 source、版本或 feature 解析失败。
    DependencyResolution {
        /// 相关 package 或锁图名称。
        package: String,
        /// 稳定错误说明。
        message: String,
    },
}

impl fmt::Display for ProjectError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ManifestNotFound { start } => {
                write!(
                    formatter,
                    "从 `{}` 向父目录未找到 gugu.toml",
                    start.display()
                )
            }
            Self::Io { path, message } => {
                write!(formatter, "无法读取 `{}`：{message}", path.display())
            }
            Self::InvalidManifest { path, message } => {
                write!(formatter, "清单 `{}` 无效：{message}", path.display())
            }
            Self::WorkspaceMember { path, workspace } => write!(
                formatter,
                "workspace `{}` 的成员 `{}` 不合法",
                workspace.display(),
                path.display()
            ),
            Self::TargetDiscovery { package, message } => {
                write!(
                    formatter,
                    "package `{}` 的 target 无效：{message}",
                    package.display()
                )
            }
            Self::PackageSelection { requested } => {
                write!(formatter, "未找到 package `{requested}`")
            }
            Self::AmbiguousPackage { requested } => {
                write!(formatter, "package `{requested}` 有歧义，请使用 owner/name")
            }
            Self::TargetSelection {
                package,
                kind,
                name,
            } => match name {
                Some(name) => write!(
                    formatter,
                    "package `{package}` 没有名为 `{name}` 的 {kind} target"
                ),
                None => write!(formatter, "package `{package}` 没有 {kind} target"),
            },
            Self::TargetRequiresFeatures {
                package,
                kind,
                name,
                missing,
            } => {
                write!(
                    formatter,
                    "package `{package}` 的 {kind} target `{name}` 缺少所需 feature："
                )?;
                for (index, feature) in missing.iter().enumerate() {
                    if index > 0 {
                        formatter.write_str(", ")?;
                    }
                    write!(formatter, "`{feature}`")?;
                }
                Ok(())
            }
            Self::UnknownFeature { package, feature } => {
                write!(formatter, "package `{package}` 未声明 feature `{feature}`")
            }
            Self::Lockfile { path, message } => {
                write!(formatter, "锁文件 `{}` 无效：{message}", path.display())
            }
            Self::MissingRegistryPackage {
                package,
                requirement,
            } => {
                write!(
                    formatter,
                    "package `{package}` 的依赖解析失败：source 没有满足 `{requirement}` 的候选版本"
                )
            }
            Self::DependencyResolution { package, message } => {
                write!(formatter, "package `{package}` 的依赖解析失败：{message}")
            }
        }
    }
}

impl std::error::Error for ProjectError {}
