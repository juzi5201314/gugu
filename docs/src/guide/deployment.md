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

## 按目标生成 API 文档 {#target-api-docs}

同一个库在不同平台上可以公开不同的接口。先运行 `gugu new --lib port-api` 并进入 `port-api`，把下面的源码保存为 `src/lib.gg`。

```gugu
//! 按目标生成 API 文档的示例。

/// 每个平台都可用。
pub fn answer() int = 42

/// Linux 目标的接口。
#[cfg(os = "linux")]
pub fn linux_hint() int = 1

/// Windows 目标的接口。
#[cfg(os = "windows")]
pub fn windows_hint() int = 2
```

在库包根目录里，把两套文档写到不同目录：

```text
gugu doc --offline --no-deps --target x86_64-linux --target-dir target/api-linux
gugu doc --offline --no-deps --target x86_64-windows --target-dir target/api-windows
```

分别打开 `target/api-linux/doc/index.html` 和 `target/api-windows/doc/index.html`，点 `port-api`，再点 `lib`。两页都有 `answer`；Linux 页还有 `linux_hint`，Windows 页则是 `windows_hint`。点 `[source]` 可查看原始源码，两个条件分支都还在。

这里的 `cfg(os = …)` 看的是 `--target` 指定的平台，不是运行命令的电脑。生成 Windows 文档不需要执行 Windows 程序，也不代替在 Windows 上测试。默认配置下，两次调用若不指定 `--target-dir`，都会写进 `target/doc/`；想保留两套结果就用不同的目录。

## 保留两种优化档位的产物 {#optimization-modes}

`-O` 选择速度优先（`speed`），`-Os` 选择体积优先（`size`）。它们不是调试和发布模式：没指定其它配置时已经使用 `speed`。想比较两档，可从同一份源码构建，并把产物放在两个目录。

运行 `gugu new --bin build-modes`，进入 `build-modes`，把 `src/main.gg` 改成：

```gugu
//! 对照两种构建档位的同一个程序。
use std.io

fn main() {
    io.println("结果: ", 6 * 7)
}
```

<!-- docs-example: output -->
```text
结果: 42
```

在包根目录为宿主构建两份可执行文件：

```text
gugu build --offline -O --target-dir target/speed
gugu build --offline -Os --target-dir target/size
```

在 `target/speed/<目标>/bin/` 和 `target/size/<目标>/bin/` 下都能找到 `build-modes`（Windows 上为 `build-modes.exe`）。优化档位不会加到文件名上，因此这里用了不同的 `--target-dir`。用同一组参数运行，两条命令都应打印 `结果: 42`：

```text
gugu run -q --offline -O --target-dir target/speed
gugu run -q --offline -Os --target-dir target/size
```

这验证两份程序的输出一致，不代表哪份在真实负载下更快。要比较大小或速度，用你实际准备部署的程序和输入。

如果希望这个包默认使用体积档，在包根目录的 `.gugu/config.toml` 中写：

```toml
[build]
opt-level = "size"
```

此后不加 `-O` 或 `-Os` 会使用 `size`，显式给 `-O` 仍会覆盖为 `speed`。用 `gugu build --offline --format json --target-dir target/configured` 核对配置时，在 `build-finish` 事件的 `payload.image-plan.optimization-goal` 中能看到实际选中的档位。

## 保留同一构建的原镜像与剥离镜像 {#strip-final-image}

`-O` 和 `-Os` 决定编译时的优化档位；`--strip` 是最终镜像上的后处理，不会把当前档位切换为体积优先。如果要保留一份原镜像供检查，再单独准备要分发的镜像，请为两次构建指定不同的输出目录。剥离不会改变产物文件名。

以[上一节的 build-modes 示例](#optimization-modes)为例，在 Linux x64 上进入同一个包，两次都选 `-O`，只为分发版本追加 `--strip`：

```text
gugu build --offline --target x86_64-linux -O --target-dir target/inspect
gugu build --offline --target x86_64-linux -O --strip --target-dir target/deploy
```

直接执行刚写出的两个文件，避免用 `gugu run` 另行构建：

```text
./target/inspect/x86_64-linux/bin/build-modes
./target/deploy/x86_64-linux/bin/build-modes
```

示例的两个程序都应打印 `结果: 42` 并正常退出。剥离只处理可移除的镜像元数据，不保证产物更小；已经没有可剥离条目的镜像甚至可能逐字节不变。分发前仍应在目标系统上直接运行实际产物并检查需要的功能。

## 可重现构建

同一 CompilerIdentity 与输入产生语义等价且可重现的结果。建议发布流水线用：

```text
gugu build --frozen              # 锁文件冻结 + 离线
gugu cache verify                # 校验全局 action cache 完整性
```

如果冻结构建报告锁文件缺失或落后，在本地按[离线检查和更新锁文件](package-build.md#refresh-lock-offline)刷新并核对，不要在发布流水线里重写锁文件。缓存键、指纹输入与失效语义见[包、依赖与构建模型](../spec/packages-builds.md)。

## 在 CI 中保存编译诊断 {#ci-compiler-diagnostics}

当 CI 需要把编译诊断交给编辑器或检查脚本时，在包根目录用下面的 Bash 步骤。它把诊断保存到 `diagnostics.ndjson`，同时让步骤保留 `gugu check` 的退出码：

```bash
status=0
gugu check --offline --format json-diagnostic-short > diagnostics.ndjson || status=$?
cat diagnostics.ndjson
exit "$status"
```

已有且必须沿用提交的锁文件时，把 `--offline` 换成 `--frozen`。这里仅捕获标准输出，不把标准错误混进诊断文件。不要只检查文件是否为空，也不要让打印日志的命令替代原退出码。

逐行解析，每行一个 JSON 对象。先看 `reason`：`compiler-diagnostic` 的 `payload` 有 `severity`、`code`、`file`、`line` 和 `column`；`cli-error` 没有源码位置，从 `payload.message` 读取原因。

检查成功且没有诊断时，文件为空；只出现警告时也可能退出 `0`。编译错误通常退出 `1`，传入未知选项等用法错误退出 `2`。

例如，给入门示例的 `main` 加上未使用的 `let spare = 3`，会记录 `severity: warning` 和 `code: E0064`，但这一步仍成功。删掉这行再运行，诊断文件会被清空。还需要 `build-start` 和 `build-finish` 等构建事件时，改用 `--format json`。字段说明见[工具链与命令行](../spec/toolchain-cli.md)。

## 预览打包文件 {#preview-package-files}

准备一个含 `src/lib.gg` 的库，例如运行 `gugu new --lib tidy-docs`。在包里添加四个文本文件：`ABOUT.md`、`docs/guide.md`、`docs/draft.md` 和 `notes.txt`。将 `gugu.toml` 的 `[package]` 改为：

```toml
[package]
name = "tidy-docs"
version = "0.0.0"
readme = "ABOUT.md"
include = ["docs/**"]
exclude = ["docs/draft.md"]
```

在包根目录运行 `gugu package --list --offline`，得到相对于包根的文件列表：

```text
ABOUT.md
docs/guide.md
gugu.toml
src/lib.gg
```

`include` 选入 `docs/` 下的候选文件，`exclude` 再移除其中的草稿。`notes.txt` 没有被选中；清单、库入口和显式声明的 README 不必写进 `include`。因此可以先用较窄的候选集合，再预览实际选入的文件。

脚本可以运行 `gugu package --list --offline --format json`，读取 `reason` 为 `package-list` 的事件中的 `payload.files`。预览不会生成归档或改写清单和锁文件，也不需要登录 registry。

## 核对本地源归档能否复现 {#reproduce-local-source-archive}

`gugu package --list` 只预览文件；要核对归档字节，需实际生成两份本地归档。用同一版本的 Gugu、同一包版本和输入内容，不要把输出写回待打包的目录。这个检查不需要登录，也不上传归档。

例如，把 `checkout_a` 和 `checkout_b` 设置为包 `portable-notes` 0.1.0 的两个源码目录，在 Bash 中运行：

```bash
(
    set -e
    out_a=$(mktemp -d)
    out_b=$(mktemp -d)
    (cd "$checkout_a" && gugu package --offline --format json --target-dir "$out_a")
    (cd "$checkout_b" && gugu package --offline --format json --target-dir "$out_b")
    cmp "$out_a/package/portable-notes-0.1.0.tar.gz" "$out_b/package/portable-notes-0.1.0.tar.gz"
)
```

两份归档逐字节相同时，`cmp` 不输出并以 `0` 退出。若不同，先核对实际被选入的文件、内容和打包工具版本；源码文件的修改时间和本地权限不写入规范归档。JSON 中的 `sha256` 是包内容摘要，并非对压缩文件本身计算的摘要；这里用 `cmp` 直接核对两份压缩文件。归档与摘要分别见[发布与生态](../spec/publishing-ecosystem.md)。

## 发布到 registry

先在 `[package]` 中显式设置 `publish = true`，并配置默认 registry。预览文件和生成归档不需要登录。以下检查不会上传归档：

```text
gugu package --list
gugu package
gugu publish --dry-run --offline
```

离线预检使用本地可用的依赖，不能确认远端是否已有这个版本。要同时要求锁文件已是最新的，用 `gugu publish --dry-run --frozen`。离线模式会拒绝实际发布、撤回和恢复版本。

在工作区里用 `gugu package -p core --list` 查看 `core` 会打包哪些文件。列表中的路径相对于包根目录。要在脚本里读取列表，加上 `--format json`，读取 `payload.files`。确认内容后，去掉 `--list` 再生成归档。

在工作区根目录执行 `gugu package -p core`，或进入 `core` 目录执行 `gugu package`，归档默认都写到工作区根目录的 `target/package/`。归档文件名不含 owner；若要保留短名和版本都相同的不同成员归档，用 `--target-dir` 分别指定输出目录。

自定义输出目录时，预览、打包和发布要使用同一个 `--target-dir`，例如 `gugu package --list --target-dir out` 和 `gugu package --target-dir out`。把 `out/` 专门留给生成物，别在里面存放要发布的文件。

归档遵守清单的 `include`/`exclude`，并默认排除凭据、临时文件与锁文件。签名要求、策略字段与 deny-yanked 语义见[发布与生态](../spec/publishing-ecosystem.md)。

确定要上传时，先确认默认 registry 和版本号。假设默认 registry 名为 `team`，可用 `gugu login team --token-stdin` 从标准输入保存凭据，再用 `gugu publish` 上传；需要签名时显式传 `--sign <key>`。

如需撤回某个已发布的版本，必须精确指定版本号，例如 `gugu yank owner/name --version 1.2.3`。要恢复这个版本，在同一条命令末尾加 `--undo`。

## 运行时旋钮

进程启动时从环境读一次配置：`GUGU_RUNTIME_PROCS`（并行度）、`GUGU_RUNTIME_GC_TARGET`、`GUGU_RUNTIME_MEMORY_LIMIT`、`GUGU_RUNTIME_STACK_MAX`、`GUGU_RUNTIME_TRACE`、`GUGU_RUNTIME_DIAGNOSTICS`、`GUGU_BACKTRACE`。完整取值表见[运行时配置](../reference/runtime-config.md)与[运行时与运维语义](../spec/runtime.md)。
