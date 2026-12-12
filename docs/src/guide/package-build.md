# 包与构建

本章讲清单、依赖、workspace 与 `build.gg` 的日常用法；权威模型在[包、依赖与构建模型](../spec/packages-builds.md)与[发布与生态](../spec/publishing-ecosystem.md)。

## 清单

`gugu.toml` 描述包的名称、target、依赖与 feature。一个 package 至少一个 lib 或 bin target；`src/main.gg` 是 bin 入口、`src/lib.gg` 是 lib 入口。

## 依赖

```text
gugu add owner/name          # 解析版本、写入清单并更新锁文件
gugu remove owner/name
gugu update                  # 按清单约束重新解析
gugu update --precise 1.2.3  # 单包精确升降
gugu tree                    # 显示依赖图
```

解析产物写 `gugu.lock`；`--locked` 要求锁文件已最新、`--frozen` 等价 `--locked --offline`、`--offline` 只用本地缓存与 vendor。CI 上建议 `gugu build --frozen`。

## registry 依赖的获取

依赖从配置的 registry 解析：索引取元数据、归档入库到全局缓存、锁文件记录 checksum 与签名。`gugu vendor` 把依赖物化到 workspace `vendor/`，配合 `--vendor` 离线构建。发布侧见[发布与生态](../spec/publishing-ecosystem.md)。

## workspace

`gugu.toml` 用 `members`/`exclude` 声明 workspace；`-p owner/name` 选单包、`--workspace` 选全部。收集式命令（`test`/`bench`/`--all-targets`/`--lib`）跳过没有对应 target 的成员。

## build.gg 与权限门

包可以提供 `build.gg` 构建脚本生成源码模块（`emit_module` 的产物进编译闭包）。权限门默认关闭：构建脚本可直接读写宿主文件系统，需显式传 `--permission` 启用检查，再按 `--*-allows` 预授权：

```text
gugu build --permission                      # 启用权限门
gugu build --read-allows 'assets/**'         # 预授权读
gugu build --write-allows 'generated/**'     # 预授权写
gugu build --env-allows 'CC'                 # 预授权环境变量
gugu build -A                                # 放行全部（慎用）
```

权限模型与门内授权语义见[包、依赖与构建模型](../spec/packages-builds.md)。

## 缓存

编译缓存按内容寻址。用 `gugu cache dir` 查看位置，`gugu cache verify` 校验缓存，`gugu cache gc` 回收旧条目。

- 只想重新生成项目产物：`gugu clean` 删除构建目录，保留缓存。默认目录是工作区的 `target/`；如果改过 `--target-dir` 或 `GUGU_TARGET_DIR`，先确认实际目录可以整个删除。
- 只想清理缓存：`gugu clean --cache`（也可用 `gugu cache clean`）清理编译缓存，`gugu clean --registry` 清理 registry 下载的依赖。两种选项可以一起使用，此时保留构建目录。

`gugu clean --all` 还会删除构建目录。清理范围和路径设置见[工具链与命令行](../spec/toolchain-cli.md)。
