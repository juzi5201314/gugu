# CLI 命令

`gugu` 是唯一入口（`gugu-gc` 等内部工具按 -Z 开关暴露）。完整参数表与输出协议见[工具链与命令行](../spec/toolchain-cli.md)。

## 子命令速查

| 命令 | 用途 |
| --- | --- |
| `gugu new <path>` / `gugu init` | 建包骨架（init 不覆盖已有入口） |
| `gugu build` | 编译并物化到 `target/<目标>/` |
| `gugu check` | 只检查，不物化 |
| `gugu run [target] [-- args]` | 编译并执行（宿主目标） |
| `gugu test` / `gugu bench` | test/bench 域（宿主目标） |
| `gugu fmt [--check] [-p <package>]` | 默认写回当前包；`--check` 只检查，`-p` 选择一个成员，`--all` 与 `--workspace` 选择整个工作区 |
| `gugu doc [--lib\|--bin <name>] [--open] [--no-deps]` | 默认优先生成库文档；`--bin cli` 选择名为 `cli` 的目标。`--open` 打开 `target/doc/index.html`，`--no-deps` 只生成所选包的文档 |
| `gugu clean` | 默认删除构建目录；`--cache` 清理编译缓存，`--registry` 清理 registry 依赖缓存，`--all` 同时处理三者 |
| `gugu add` / `update` / `tree` / `vendor` | 依赖管理 |
| `gugu remove <package> [--normal\|--dev\|--build]` | 按清单中的键移除依赖；不指定范围时移除普通、测试、构建表中的所有同名条目 |
| `gugu package` / `publish` / `yank` / `login` | 发布流 |
| `gugu cache <子命令>` | 管理编译缓存：`dir`、`clean`、`gc`、`verify` |
| `gugu explain <code>` / `gugu explain --list` | 解释诊断码或 lint 名，或列出全部可查询项 |
| `gugu version` / `gugu help` | 版本与帮助 |

要查哪个成员引入了某个版本，见[追查两个版本分别从哪里引入](../guide/package-build.md#trace-duplicate-versions)。

## 常用全局参数

`--format text|json|json-diagnostic-short`、`--offline`、`--locked`、`--frozen`、`--vendor`、`--require-signature`、`--deny-yanked`、`--target <目标>`、`-p owner/name`、`--workspace`、`--lib`/`--bin`/`--test`/`--bench`/`--example`/`--all-targets`、`--features`、`--strip`、`--permission` 与 `--read-allows` 等 build.gg 预授权、`--config`、`--cache-dir`、`--target-dir`、`-Z`。

优先级：命令行选项 > 环境变量 > 显式 `--config` 文件 > workspace 配置 > 用户配置 > 内置默认。多份显式配置按命令行顺序读取，后面的可覆盖同一键。可用[缓存位置示例](../guide/package-build.md#cache-config-precedence)核对生效结果。

优化目标默认 `speed`：`gugu build main.gg -O` 等价于 `--opt-level=speed`；`gugu build main.gg -Os` 等价于 `--opt-level=size`。也可在 `.gugu/config.toml` 的 `[build]` 中写 `opt-level = "size"`，命令行优先，重复指定报错。两档均保留独立可执行文件；size 降低内联预算、禁用扩张循环的优化，并共享安全的重复代码。预编译 runtime/std 按档位选择，缓存不会混用。

## 格式化源码 {#formatting}

`gugu fmt` 写回当前包中需要调整的源码。只想先看哪些文件会变，用 `gugu fmt --check`。在没有根包的工作区根目录，使用 `gugu fmt --all --check` 检查所有成员；确认后运行 `gugu fmt --all` 写回。

只想整理工作区里的 `util`？用 `gugu fmt -p util --check` 确认差异，再运行 `gugu fmt -p util`。同名成员请用 `-p owner/util` 区分。

- `gugu fmt --check` 通过时退出码为 `0`。存在格式差异时退出码为 `1`，文本输出标出每个文件的首处差异，例如 `src/main.gg:7:14`。行、列从 1 开始，列按 Unicode 标量计。
- 读取或解析失败也会返回非零退出码。先看报错再决定是否写回：语法错误需要修改源码，非法 UTF-8 报告的是从 0 开始的字节偏移。详见[格式化与代码风格](../spec/format-style.md)。

## 输出协议

`--format json` 每行输出一个 JSON 对象。`reason` 表示事件类型，`payload` 包含事件数据。例如，`gugu --format json fmt --all --check` 为每个有差异的文件输出一个 `fmt-diff`（含 `path`、`line`、`column`），检查完成后输出一个 `fmt-result`（含 `changed`、`check`）。

`gugu --format json new hello` 和 `gugu --format json init` 成功时都输出一条 `scaffold` 事件，`payload.result` 为 `"ok"`。只想收集错误时，改用 `--format json-diagnostic-short`，成功时没有输出。

要在脚本里定位编译缓存，用 `gugu cache dir --format json` 读取 `cache-dir` 事件的 `payload.dir`。要查诊断说明，用 `gugu explain missing_docs --format json` 读取返回对象的 `code` 和 `description`。两种查询在短诊断模式下成功时都不输出结果。

`--format json-diagnostic-short` 只输出诊断，每条一行，可能有多条。编译诊断 `compiler-diagnostic` 包含 `code`、`severity`、`file`、`line`、`column`、`message` 等字段；没有源码范围的 `cli-error` 使用 `message` 和 `suggestion`。格式差异不是诊断：`gugu --format json-diagnostic-short fmt --check` 可能没有任何输出却返回 `1`。脚本应检查退出码；如果还需要文件列表，改用 `--format json`。完整协议见[工具链与命令行](../spec/toolchain-cli.md)。

需要保留 `gugu check` 的退出码并保存诊断文件时，见[在 CI 中保存编译诊断](../guide/deployment.md#ci-compiler-diagnostics)。
