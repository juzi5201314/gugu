# 部署与发布

本章介绍如何为目标平台构建程序、检查产物，以及把源码包发布到 registry。命令和发布规则见[工具链与命令行](../spec/toolchain-cli.md)与[发布与生态](../spec/publishing-ecosystem.md)。

## 产物

`gugu --version` 中的 `host:` 表示编译器所在的平台。`--target` 选择这次构建的目标平台；没有通过命令行、环境变量或配置文件指定目标时，默认使用宿主平台。当前登记的目标见 [ABI 与兼容性矩阵](../reference/abi-compat.md)：

| 目标名 | 目标平台 | 可执行文件格式 |
| --- | --- | --- |
| `x86_64-linux` | Linux x64 | ELF64 |
| `x86_64-windows` | Windows x64 | PE32+ |
| `aarch64-linux` | Linux Arm64 | ELF64 |
| `aarch64-macos` | macOS（Apple 芯片） | Mach-O 64 |

以可执行包 `hello` 为例，在包目录里执行：

```text
gugu build
gugu build --target x86_64-windows
gugu build --target aarch64-linux
gugu build --target x86_64-linux --strip
```

在默认输出目录下，Windows 产物是 `target/x86_64-windows/bin/hello.exe`，Linux Arm64 产物是 `target/aarch64-linux/bin/hello`。最后一条命令对 Linux x64 的最终镜像执行 `strip`。其他产物按种类放在同一目标的 `lib/`、`tests/`、`benches/`、`examples/` 中，构建日志在 `target/build-logs/`。

交叉构建成功只说明生成了目标平台的可执行文件，不代表程序已经在该平台运行过。部署前应在目标系统上运行程序、检查动态库依赖并执行测试。编译器登记的目标也不等于已发布的工具链安装包；发布计划见[发布清单](../reference/release-manifest.md#artifacts)。

## 可重现构建

同一 CompilerIdentity 与输入产生语义等价且可重现的结果。建议发布流水线用：

```text
gugu build --frozen --locked     # 锁文件冻结 + 离线
gugu cache verify                # 校验全局 action cache 完整性
```

缓存键、指纹输入与失效语义见[包、依赖与构建模型](../spec/packages-builds.md)。

## 发布到 registry

```text
gugu login <registry>            # token 写入本地凭据（0600）
gugu package --list              # 预览文件列表，不写归档
gugu package                     # 生成归档并计算校验和
gugu publish --dry-run           # 走完整校验不上传
gugu publish                     # 上传归档 + 签名
gugu yank owner/name             # 撤回已发布版本
```

在工作区里用 `gugu package -p core --list` 查看 `core` 会打包哪些文件。列表中的路径相对于包根目录。要在脚本里读取列表，加上 `--format json`，读取 `payload.files`。确认内容后，去掉 `--list` 再生成归档。

在工作区根目录执行 `gugu package -p core`，或进入 `core` 目录执行 `gugu package`，归档默认都写到工作区根目录的 `target/package/`。归档文件名不含 owner；若要保留短名和版本都相同的不同成员归档，用 `--target-dir` 分别指定输出目录。

自定义输出目录时，预览、打包和发布要使用同一个 `--target-dir`，例如 `gugu package --list --target-dir out` 和 `gugu package --target-dir out`。把 `out/` 专门留给生成物，别在里面存放要发布的文件。

归档遵守清单的 `include`/`exclude`，并默认排除凭据、临时文件与锁文件。签名要求、策略字段与 deny-yanked 语义见[发布与生态](../spec/publishing-ecosystem.md)。

## 运行时旋钮

进程启动时从环境读一次配置：`GUGU_RUNTIME_PROCS`（并行度）、`GUGU_RUNTIME_GC_TARGET`、`GUGU_RUNTIME_MEMORY_LIMIT`、`GUGU_RUNTIME_STACK_MAX`、`GUGU_RUNTIME_TRACE`、`GUGU_RUNTIME_DIAGNOSTICS`、`GUGU_BACKTRACE`。完整取值表见[运行时配置](../reference/runtime-config.md)与[运行时与运维语义](../spec/runtime.md)。
