# 工具链与命令行

本章规范 Gugu 工具链的命令行契约：可执行入口、子命令、参数、输出格式、退出码、配置文件与环境变量。语言语义见其它章节；本章只规范用户与工具链之间的接口。

## 可执行入口

工具链只有一个可执行文件 `gugu`。所有功能都通过子命令暴露；不存在 `guguc`、`gugu-fmt` 等独立可执行文件。`gugu` 是单一静态可执行文件，不依赖运行时安装器、组件管理器或外部插件。

`gugu` 无子命令时等价于 `gugu help`。`gugu --version` 与 `gugu version` 等价。

## 全局参数

以下参数对所有子命令有效，除非子命令明确禁止：

| 参数 | 含义 |
| --- | --- |
| `--format <text\|json\|json-diagnostic-short>` | 输出格式，默认 `text` |
| `--color <auto\|always\|never>` | 颜色输出，默认 `auto` |
| `-q`、`--quiet` | 只输出错误与最终结果 |
| `-v`、`--verbose` | 输出详细进度与缓存命中信息 |
| `--offline` | 禁止 registry、镜像、Git 和其它工具链网络访问 |
| `--locked` | 要求锁文件已是最新，否则失败 |
| `--frozen` | 等价于 `--locked --offline` |
| `--vendor` | 从 workspace `vendor/` 读取依赖 |
| `--require-signature` | 要求解析选定（含已锁定）的 registry package 具有用户信任配置中的有效签名 |
| `--deny-yanked` | 拒绝解析结果中包含已锁定的 yanked package |
| `--target <target>` | 目标名，见[平台与 ABI 参考](platform-abi.md)，默认宿主 |
| `-p <owner/name>`、`--package <owner/name>` | 选择 package |
| `--workspace` | 选择整个 workspace |
| `--lib` | 选择 lib target |
| `--bin <name>` | 选择 bin target；不写名字时选择全部 bin |
| `--test <name>` | 选择 test target |
| `--bench <name>` | 选择 bench target |
| `--example <name>` | 选择 example target |
| `--all-targets` | 选择所有 target |
| `--features <list>` | 启用 feature，逗号分隔 |
| `--no-default-features` | 禁用默认 feature |
| `--all-features` | 启用所有 feature |
| `--strip` | 对最终镜像执行 strip |
| `-O`、`--opt-level=speed` | 优先执行速度；默认优化目标 |
| `-Os`、`--opt-level=size` | 优先镜像体积；应用、依赖与 runtime/std 使用同一档 |
| `--permission` | 启用 build.gg 权限门 |
| `-A` | 允许 build.gg 全部操作 |
| `--read-allows <glob>` | 预授权读路径 |
| `--write-allows <glob>` | 预授权写路径 |
| `--env-allows <glob>` | 预授权环境变量 |
| `--net-allows <glob>` | 预授权网络主机 |
| `--run-allows <glob>` | 预授权进程执行 |
| `--config <path>` | 追加配置文件 |
| `--cache-dir <path>` | 覆盖缓存目录 |
| `--target-dir <path>` | 覆盖 target 目录 |
| `-Z <flag>` | 编译器内部开发开关；见[开发接口](#development-interface) |

参数优先级：命令行参数 > 环境变量 > workspace 本地配置 > 用户配置 > 内置默认。

全局选项写在子命令前后都受同一组互斥规则约束。`--lib`、`--bin`、`--test`、`--bench`、`--example` 和 `--all-targets` 不能混选；`--all-features` 不能与 `--features` 或 `--no-default-features` 同用；`--quiet` 与 `--verbose` 互斥。例如 `gugu --lib check --bin cli` 是用法错误，在读取项目、写锁或编译前以退出码 `2` 拒绝。`--` 后的程序或运行器参数不参与这项检查。

只接收一个值的全局选项在整条命令中只能指定一次。即便分别写在子命令前后，`gugu -p left fmt -p right` 也会以退出码 `2` 拒绝，不会按最后一个包名格式化源码。长短拼法、附着值和等号形式指向同一个选项；重复给出相同值也不例外。要启用多个 feature，请使用一份逗号分隔的 `--features` 列表。程序实参和可追加选项（例如 `--config`）不受此限制。用 `--target-dir=路径` 这类附着写法时，第一个等号之后都是参数值；解析路径参数不会把原生系统字符串转换成 UTF-8 来替换路径。

优化目标只接受 `speed` 或 `size`，没有环境变量覆盖项；命令行优先于 `[build] opt-level`。同一次命令重复指定优化目标（包括混用别名）是用法错误。`run` 等命令的 `--` 之后属于程序参数，不解析优化别名。宿主 `build.gg` 使用默认 speed 档；目标程序的档位不传播到宿主构建任务。

用不同目录保留两档产物并验证生效配置的例子，见[保留两种优化档位的产物](../guide/deployment.md#optimization-modes)。

## 子命令

### `gugu new <path>`

创建新 package 或 workspace。`--lib` 创建 lib package，`--bin` 创建 bin package（默认），`--workspace` 创建 workspace 根（`members = ["*"]` 且 `exclude = ["target", "vendor", ".*"]`）。默认排除构建目录、依赖副本和根下以点开头的目录，避免把 `.git`、`.gugu` 等当作成员。该排除项只写入新清单，不改变已有工作区的 glob 规则。生成的 `gugu.toml` 只含必要字段。`init` 不覆盖已存在的 `src/main.gg`/`src/lib.gg` 入口；骨架文件一律不覆盖已有路径。

创建普通包前，`new` 和 `init` 会检查从目录名推导出的包名。`std` 是保留名称；例如 `gugu new STD` 会在创建目录或写入文件前以退出码 `2` 拒绝。纯工作区不推导包名，因此 `gugu new --workspace std` 仍可使用。

在 `new` 和 `init` 子命令中，`--bin` 是选择包类型的开关，不接收目标名。`gugu new --bin hello` 与 `gugu new hello --bin` 都在 `hello` 目录创建可执行包，`gugu init --bin` 使用当前目录。`build` 等命令仍支持用 `--bin <name>` 选择目标。

`new` 和 `init` 不选择已有项目。它们不接受 `-p` / `--package`、`--test`、`--bench`、`--example`、`--all-targets`、`--features`、`--no-default-features` 或 `--all-features`。无论这些参数放在子命令前还是后，命令都在写入前以退出码 `2` 报错，不会默默创建默认的可执行包。选择骨架类型请用 `--lib`、`--bin` 或 `--workspace`。

`new --workspace` 和 `init --workspace` 只写工作区清单，不从根目录名推导包名，也不生成 `src/` 入口。根目录名不必是合法的包名；各成员包仍按包名规则检查。`--workspace` 不能和 `--lib`、`--bin` 同时指定；冲突时命令以退出码 `2` 拒绝，且不会创建目录或写文件。

新建 bin 包的 `src/main.gg` 只包含 `fn main() {}` 和末尾换行。新建库包的 `src/lib.gg` 包含模块说明和带文档的公开函数 `pub fn answer() int`，返回 `42`。直接依赖此库的包可以通过依赖别名调用 `answer`。`new` 与 `init` 新写入的入口文件无需再排版即可通过 `gugu fmt --check`；已有入口文件不会为满足此规则而被改写。

### `gugu init`

在当前目录初始化 package 或 workspace，语义同 `new`，但不创建目录。

`new` 和 `init` 成功时，`--format json` 各输出一条 `scaffold` 事件，`payload.result` 为 `"ok"`。同一对象还保留 `new` 原有的顶层 `kind: "scaffold"` 与 `result: "ok"`，不会重复输出事件。`json-diagnostic-short` 成功时不输出；用法错误在两种 JSON 格式下都输出 `cli-error`，退出码为 `2`。默认文本模式下，`new` 逐行列出创建的文件，`init` 成功时保持静默。

### `gugu build`

编译选中 target。无 target 选择器时，默认选择当前 package 的 lib 与所有 bin；在 workspace 根且无 `-p` 时，依次选择 `default-members`、根 package 或全部成员；在成员目录启动时默认只选择当前 package。`--workspace` 覆盖默认选择并包含根 package 在内的全部成员。

编译成功后把镜像物化到 `target/<target>/` 下种类目录（`bin`、`lib`、`tests`、`benches`、`examples`，见[缓存与 Target 视图](packages-builds.md#cache-and-target-view)），并在 `build-logs/` 写本次 action graph 的可读日志；image 与 `--strip` 后的 stripped image 作为两个末端 action 记入编译 action cache。`--strip` 不改变编译优化档位，也不保证缩短文件；[部署示例](../guide/deployment.md#strip-final-image)展示如何同时保留原镜像和剥离镜像。`check` 不物化。

`gugu build <file.gg>` 是单文件编译入口：绕过 package 模型，直接把该文件作为闭世界根编译。此时 `-p`、`--workspace`、`--features`、`--no-default-features`、`--all-features`、`--lib`、`--bin`、`--test`、`--bench`、`--example`、`--all-targets` 非法。`--target`、`--strip`、`--offline` 仍有效；产物写到当前目录或 `--target-dir` 指定目录。

Unix 宿主写出可执行产物后，按落盘文件的属主、组和其它用户读权限分别补对应的执行位，不额外扩大读写权限；通常的 `0644` 变为 `0755`，受 umask 限制的 `0600` 变为 `0700`。该规则同时适用于单文件和项目构建，以及 `--strip` 输出；覆盖已有单文件产物时也必须重新补执行位。权限设置失败必须报错，不能报告构建成功。非 Unix 宿主不设置 Unix 权限位。

构建成功摘要在本目标所需的产物和构建日志都写出后才显示。写出失败时报告具体错误并返回退出码 `2`，不能同时显示 `build succeeded`。编译诊断仍先于写出阶段报告。创建 `generated/` 或 `build-logs/` 失败时，诊断标明实际生效的输出目录和失败的子目录，不把自定义目录写成默认的 `target/`。

### `gugu check`

只执行解析、类型检查与代码生成前的全部检查，不生成最终镜像。比 `build` 快，用于 IDE 与快速反馈。target 选择规则同 `build`。

`check` 同样完成具体类型集合冻结和后期常量求值；后期求值失败属于编译失败，
不能返回成功计划。bootstrap 的 JSON `image-plan` 包含 `type-id-count`、
`type-universe-fingerprint`、`late-constant-count` 和 `late-constants-fingerprint`，
以及 `gir-body-count`、`gir-block-count`、`gir-statement-count`、`gir-fingerprint`、
`placement-count`、`turn-region-count`、`local-heap-count`、`shared-heap-count` 和
`placement-fingerprint`。`build`/`check` 的成功计划还包含 LIR 与固定优化管线的
`lir-body-count`、`lir-block-count`、`lir-instruction-count`、`lir-memory-operation-count`、
`lir-safepoint-count`、`lir-fingerprint`、`optimization-revision`、`poll-budget`、
`poll-count`、`poll-free-leaf-count`、`poll-summary-fingerprint` 与
`runtime-checks-elided-count`。runtime raw 契约还报告 `raw-model-fingerprint`、
`raw-size-class-count`、`raw-shard-count`、`raw-batch-max-items`、`raw-batch-soft-bytes`、
`raw-message-node-capacity`、`raw-resource-class-count`、`raw-resource-cell-header-bytes`、
`raw-resource-kind-count`、`raw-release-descriptor-count`、`raw-resource-sites`、
`raw-release-sites`，以及平台范围与账本字段 `platform-profile`、`platform-op-count`、
`platform-range-class-count`、`platform-contract-fingerprint`、`platform-range-demand` 与
`ledger-category-count`，以及调度字段 `scheduler-local-capacity`、
`scheduler-remote-shard-count`、`scheduler-batch-max-items`、`scheduler-service-interval`、
`scheduler-service-batch`、`scheduler-contract-fingerprint` 与 `scheduler-runtime`。
等待契约还报告 `wait-inline-select-cases`、`wait-scratch-class-count`、`wait-node-class-count`、
`wait-contract-fingerprint`、`wait-demand` 与 `wait-runtime`。
fingerprint 编码为 32 个字节的数组。这些字段只说明已验证的
编译计划，不代表最终可执行镜像已经写出，也不承诺 TypeId 跨镜像稳定。

runtime 契约签名的记录目录不计入 executable mono/GIR/LIR body 数量；它仍须完成全部布局交叉验证。内置源码上未被实际引用的 `#[used]` 项不扩张用户执行闭包，用户源码的 `#[used]` 语义不变。内部 fingerprint/query/artifact 身份采用版本化的稳定二进制编码，CLI 的 JSON/NDJSON 外部格式不变。

`large_copy` 默认警告仍可返回成功计划；`#[deny(large_copy)]` / `#[forbid(large_copy)]`
使检查失败且 `image-plan` 为 `null`。
协程 runtime 计划在 `coroutine-runtime` 中报告版本化 record 大小、对齐、字段偏移、stack arena/class/cache 策略、x86_64 switch/restore-only 片段，以及来自优化后 LIR 的创建点、入口检查和 suspend 需求。`coroutine-contract-fingerprint` 是该对象的 32 字节内容身份；这些内部字段不构成跨镜像稳定 ABI。

调度 runtime 计划在 `scheduler-runtime` 中报告本地队列容量、分片数、batch 上限、service 节奏，以及来自优化后 LIR 的创建点、`RuntimeCall::Yield` 计数与 suspend 需求。`scheduler-contract-fingerprint` 是该对象的 32 字节内容身份；这些内部字段不构成跨镜像稳定 ABI。

等待 runtime 计划在 `wait-runtime` 中报告内联 select case 上限、scratch/wait-node class、源种类与 node 字段目录，以及来自优化后 LIR 的 channel/Join/select 需求计数。`wait-contract-fingerprint` 是该对象的 32 字节内容身份；这些内部字段不构成跨镜像稳定 ABI。

### `gugu run [target] [-- args...]`

编译并运行 bin target；`--example <name>` 改为编译并运行指定 example target。无 target 时按 `default-run` 或唯一 bin 选择；多个 bin 且无 `default-run` 是错误。位置 target 与 `--example` 不能同时使用。程序实参必须放在 `--` 后：`gugu run -- a1 a2` 向默认 target 传递两个实参，`gugu run app -- a1 a2` 显式选择 `app`。分隔符之后的值全部原样传给程序，包括形如工具链选项的值与非 UTF-8 OS 字符串，不再用于 target 选择或工具链选项解析。可执行镜像只能在宿主目标上运行：`--target` 不是宿主目标时按用法错误拒绝，退出码 `2`。进程透传子镜像的退出码。

在 `gugu run` 启动的程序里，`std.env.args()` 返回的第 0 项是启动时给出的程序名，`--` 后的实参从索引 1 起按原顺序排列。没有实参和传入一个空实参是两种不同情况：前者没有索引 1 的项，后者在该处保留空 `OsString`。

子进程沿用发起 `gugu run` 时的工作目录。`-p` 选择包，而 `--target-dir` 指定产物目录；两者都不切换运行目录。

`default-run` 与候选 bin 列表来自同一次项目发现，填写的是发现的 bin 名而非源文件路径。指定的默认名称不存在时，命令报错，不回退到其它 bin。显式给出位置目标或 `--bin <name>` 时，不使用 `default-run`。文件入口与目录入口的配套示例见[为多个可执行入口指定默认项](../guide/package-build.md#multiple-bin-default)。

`gugu run app --bin other` 指定了两个不同的 bin，命令在读取项目和写锁前以退出码 `2` 拒绝。两处名称相同、`--bin` 没有附带名称，或 `--bin` 位于程序实参分隔符 `--` 之后时，不构成冲突。

执行命令不会忽略不支持的目标选择器再运行默认程序。`run` 只接受 bin（位置参数或 `--bin`）和 `--example`，不接受 `--lib`、`--test`、`--bench` 或 `--all-targets`。`test`、`bench` 都不接受 `--bin` 或 `--example`；`test` 也不接受 `--bench`。这些组合在解析项目依赖、写锁或编译前以退出码 `2` 拒绝。此检查不适用于 `--` 后的程序实参。

### `gugu test`

编译并运行测试。默认在 test 域下收集 lib 与全部 test target；`--test <name>` 只运行该 test target；`--lib` 只编译并运行库内测试。`cfg(test)` 生效，默认生成测试 harness 入口，库源码不要求 `main`；`harness = false` 的 test target 使用其普通 `main`。`--all-targets` 编译所有 target，但只执行 lib 与 test 的测试产物。`-- <args>` 传给测试 harness 或自定义测试入口。可执行镜像只能在宿主目标上运行，`--target` 非宿主时按用法错误拒绝。

内建测试运行器支持 `--exact`。如 `gugu test --test basic -- --exact basic.advances` 只运行该完整身份，不会连带匹配 `basic.advances_twice`。可先用 `--list` 查看名称，也可同时传 `--exact` 和 `--list` 验证选择。运行器选项必须放在 `--` 之后，不改变编译范围。

`gugu test -- --ignored` **只运行**标记了 `#[ignore]` 的用例。要像之前一样一起执行普通用例，请使用 `gugu test -- --include-ignored`。这两个运行器选项互斥；可分别加 `--list` 预览选择结果。

`gugu test -- --skip slow` 和 `gugu bench -- --skip slow` 会排除完整名称包含 `slow` 的用例。可多次指定 `--skip`；与 `--exact` 合用时，每个排除词也是完整名称。`--list` 可预览筛选结果。只有内建运行器解析这些参数，`harness = false` 的目标仍然收到原始实参。

在 `--` 后给内建运行器传 `-h` 或 `--help`，例如 `gugu test -- --help` 和 `gugu bench -- --help`，只显示运行器用法，不执行用例。它们仍编译所选目标；若只想看工具选项，使用 `gugu test --help` 或 `gugu bench --help`。内建运行器遇到未知选项时报告失败，不会忽略拼写错误后执行整套用例。测试专用的 `--ignored`、`--include-ignored` 不能用于基准。

### `gugu bench`

使用内建运行器时，`gugu bench -- --list` 只列出基准，不运行测量。默认按名称子串筛选，也可用 `gugu bench --lib -- --exact lib.measured` 按完整身份选择。`--list` 与筛选可一起使用。对 `harness = false` 的目标，工具仍会运行自定义入口并原样传递这些参数。

`--test <name>` 只选择该 test target，在 bench 域收集它的 `#[bench]`，不执行该文件的 `#[test]`，也不编译无关的测试目标。名称不存在或所需 feature 未启用时按用法错误拒绝。

编译并运行 benchmark。默认在 bench 域下收集 lib、test 与 bench target 的 `#[bench]`；`--bench <name>` 选择单个 bench target，`--lib` 只编译并运行库内 benchmark，`--all-targets` 编译所有 target，但只执行 lib、test 与 bench 的 benchmark 产物。bench 域不运行 `#[test]` 或文档测试。`harness = false` 的 bench 保留普通 `main` 入口。

`test` 和 `bench` 的普通位置参数传给运行器，不会提前结束工具参数解析。`--` 之前的 `--test`、`-p`、`--features`、`--format` 等选项仍由工具识别，即使它们位于筛选词之后。`--` 之后的内容按原顺序传给运行器或自定义入口，不再解析为工具选项。需要传递以 `-` 开头的运行器参数时使用 `--`，如 `gugu test --test basic -- --list`。

执行型收集选择（`test`/`bench` 默认全量、`--all-targets`、`--lib`）在 workspace 中允许成员没有对应 target，该成员被跳过；显式或单 target 选择（`run`、`--test <name>`、`--bench <name>`）始终要求匹配：所需 feature 未启用、名称缺失或无任何匹配 target 时按用法错误拒绝，退出码 `2`。

收集选择结束后，若整个所选 package 集没有可执行 target，命令以退出码 `0` 输出一次零用例摘要：test 为 `test result: ok. 0 passed; 0 failed; 0 ignored`，bench 为 `bench result: ok. 0 measured; 0 failed`。`--quiet` 保留摘要；JSON 分别发布成功且计数为零的 `test-result` 或 `bench-result` 事件，`json-diagnostic-short` 不发布成功摘要。

### `gugu fmt`

格式化源码并写回规范排版，具体规则见[格式化与代码风格](format-style.md)。`--check` 只检查不写入，存在差异时退出码为 `1`；默认处理当前包，`-p <package>` 选择单个成员，`--all` 和 `--workspace` 都选择整个工作区；单包选择与整工作区选择不能同时指定。该命令不执行 `build.gg`、不下载依赖，也不改写 `vendor/`、`target/` 或清单。

例如 `gugu fmt --test basic` 不能只格式化测试文件，因此会报错并保持所有源码不变。若要预览包内所有文件的变化，改用 `gugu fmt --check`；在工作区内可加 `-p <package>` 限定成员。

写回模式先检查全部所选文件。若后面的文件有语法错误，前面的文件也保留原文；写回阶段则逐个替换文件，不保证整批回滚。`--check` 仍按扫描顺序报告差异。

格式化时使用生效的 `--target-dir` 和 `--cache-dir`（也可由环境或配置提供）识别生成目录。例如 `gugu fmt --all --target-dir out` 不会把 `out/` 中生成的 `.gg` 当成源码。

### `gugu doc`

生成 API 文档。默认对选中的每个 package 编译 lib target（没有可用的 lib 时，取默认构建集合中的首个可用 bin），收集公共模块、函数、类型、字段、trait、trait 方法和常量的签名与 `///`/`//!` 文档，渲染为 `<target-dir>/doc/<package>/` 下的静态 HTML：每个模块一页，列出公共项签名、文档与指向行锚点源码页的 `[source]` 链接；`<target-dir>/doc/index.html` 汇总本次生成的全部 package。

`--target` 决定用于 API 收集的目标配置，例如 `cfg(os = "windows")` 按 Windows 目标求值。源码页仍显示原文件。输出的 `doc/` 子目录不随目标改变，保留多个目标的结果时要给各次调用指定不同的 `--target-dir`。生成文档不执行目标程序。

`gugu doc --lib` 只编译所选包的库，缺少库时不会改为生成二进制目标的文档。`gugu doc --bin cli` 指定名为 `cli` 的二进制目标，即使同包有库也按此选择。页面包含该 bin 及它的共享源码（包括同一源码根下的库），不包含其它 bin 的专属模块。未给 `--bin` 附加名称时，每个所选包必须恰有一个启用的 bin。显式目标不存在、所需 feature 未启用或候选不唯一时，命令以退出码 `2` 报错，不发布文档。可用 `--features` 启用所需特性。依赖包仍按默认规则选取目标，不继承根包的 bin 名称。

模块级 `#![cfg(...)]` 排除的文件不列入本次包目录，也不为它生成模块页或源码页。模块本身启用时，即使所有声明都被 `cfg` 排除，仍保留模块说明与完整源码页。

源码页来自本次编译的源码快照，按完整的逻辑路径对应到模块，不按文件名或目录顺序猜测。不同目录中的同名文件各自显示原文，空文件保留空源码页。缺少对应快照时生成失败，不以空页面代替。

API 页面只列出当前配置启用的结构体和 union 公共字段、枚举变体，保留它们在源码中的顺序。源码页仍显示原文件。公共项和成员的源码链接定位到名称所在行，而不是它之前的 `cfg` 属性；行号不因筛选而改变。通过 `comptime source` 生成的声明和成员仍显示生成后的签名与说明，源码链接指向宿主文件中最外层宏调用的起始行，不用生成片段的局部行号跳转。

公开 newtype 的唯一字段写有 `pub` 时，API 页按访问它的下标 `0` 列出字段签名和说明。例如 `pub struct Id(pub uint)` 的字段链接是 `#i-Id.0`，源码链接定位到字段类型所在行。私有字段不生成成员条目。

元组变体的签名只列出当前配置启用的载荷类型，按构造时的位置排列；若全部位置都被排除，保留空括号。具名变体的公共字段列在所属变体下，按同样的配置筛选，各自保留类型、说明和源码行。例如 `Message.Record.code` 与 `Message.Other.code` 可分别通过 `#i-Message.Record.code` 和 `#i-Message.Other.code` 定位。

写了显式判别值的枚举变体，签名保留等号和原表达式，例如 `Start = -2`、`Payload(string) = FIRST + 2`。文档不把表达式改写成计算结果，也不为省略判别值的变体补编号。

公共函数、trait 方法和公开固有方法的形参表也按当前配置展示。被 `cfg` 排除的参数及其属性不出现在签名中；其余形参按声明顺序保留，全部被排除时显示 `()`。例如 `pub fn read(#[cfg(false)] old: int, key: int) int` 显示为 `pub fn read(key: int) int`。源码页仍保留原声明，链接位置不变。

对公共结构体、枚举、union 和类型别名，API 页面在字段或变体之后，按源码顺序列出该类型各段固有 `impl` 中启用的 `pub fn`、`pub const` 和 `pub type`。实现块可以写在类型声明之前。成员签名保留 `impl` 头部，以区分不同的泛型约束或具体类型；源码链接指向成员声明。不含任何可展示成员的固有 `impl` 不单列条目，源码页仍保留完整实现块。字段与方法同名或不同实现块有同名成员时，各自有独立的页内链接。私有类型和私有成员不列入 API，trait 实现不重复展示 trait 声明的成员。

模块页也列出启用的 `pub use` 再导出，按使用者能导入的名称提供摘要和位置链接。例如 `pub use math.{triple as times_three, FACTOR}` 生成 `times_three` 和 `FACTOR` 两项，每项只显示自己的再导出签名。分组内各项优先使用自己的 `///`，没有时使用整组的说明。源码链接指向本模块中转发该名字的位置，不重复展示来源声明的成员。普通 `use` 和当前配置排除的名字不出现在 API 列表里。

公共类型别名的签名包含等号和目标类型，例如 `pub type Count = u32`。trait 中声明了默认类型的关联类型也显示默认类型，未声明默认类型时只显示声明头。函数体和常量、静态项的初始化表达式不属于签名。

签名按声明中的词法记号提取。记号之间的注释和空白折叠成一个空格；注释内的括号、等号、分号或逗号不影响签名边界，字面量内部的空白和符号保留原文。宏生成的声明按各自展开片段的记号处理。

每个包在本次总览中只列出一套 API 页面。`--test`、`--bench`、`--example` 和 `--all-targets` 不适用于 `doc`，在解析项目依赖前以退出码 `2` 拒绝。

总览按生成顺序列出包目录，链接相对于总览文件，路径段用 `/` 分隔，不含 `--target-dir` 的绝对路径。重新生成时，总览和包目录只链接本次生成的页面；不会清理目录里未被覆盖的旧文件。若要分发整份静态文档，请用 `--target-dir` 指定空目录。

包目录中的模块摘要和模块页中的公共项摘要展示第一段正文。开头的空行和整块围栏示例不进入摘要；如果没有正文，摘要留空。同一段内的换行合并成一个空格，空行或新围栏结束这一段。完整说明保留全部段落和示例。

文档段落和摘要中成对、等长的反引号把内容标为行内代码，例如 `` `value` ``。从左到右，每个开标记与之后第一个等长的连续反引号配对；夹在配对之间的其它反引号只显示为代码文字。未配对的反引号按正文保留，不影响同一段后续能配对的标记。围栏代码不再次解析行内标记。点击公共项或成员的名称、源码行号可定位到对应位置，再复制浏览器地址即可分享该位置。定位链接沿用 `#i-项名`、`#i-项名.成员名` 和 `#L行号`，当前定位的标题或源码行会高亮。

页面中的标题、签名、说明文字和源码按原文显示：原始 `&`、`<`、`>`、`"` 分别编码为 HTML 实体，其余 UTF-8 内容保留。原文中的实体样式文本不被当作已有 HTML，例如 `&amp;` 在页面源码中写成 `&amp;amp;`，浏览时仍显示原来的 `&amp;`。

不同命名空间的公共项可以同名。例如模块中先声明函数 `Count`，再声明类型 `Count`，两项在目录和标题中分别链接到 `#i-Count` 和 `#i-Count-2`。只对本次实际列出的同名项按出现顺序编号。成员在所属类型内独立编号，已有的 `#i-Count.value` 不因类型与函数同名而改变。

具名变体的字段使用所属变体的完整锚点，再附加 `.` 和字段名。同一变体的其他字段沿用相同前缀；另一个变体或类型的字段则从各自的前缀开始。

代码围栏以行首（可有缩进）至少三个连续反引号开始，其后可写不含反引号的语言标记。闭栏必须单独占行，除空白外只有连续反引号，且数量不少于开栏。较短的反引号行、带文字的标记和空行都保留在示例内；到文档末尾仍未闭合时，剩余内容也按代码处理。要展示含三反引号围栏的示例，外层可用四个反引号。

从模块页顶部点“源码”可打开该模块的完整源文件，即使模块中没有公共项或源文件为空。公共项和成员旁的 `[source]` 仍直接定位到声明行。

源码页从 1 开始为每行设置行锚点，LF 和 CRLF 各计为一次换行。空白行也有锚点，最后一行可以没有结束换行符；文件末尾的换行符不额外产生一行，空文件没有行锚点。

在源码页点顶部的模块名可返回对应 API 页，点包名可返回包目录。包目录保留 `index.html`；名为 `index` 的模块使用 `mod-index.html`，与包目录分开。每个包目录的“所有包”链接都指向本次生成的文档总览。链接使用相对路径，工作区成员和 `deps/` 下的依赖包都可离线浏览。

文档始终由锁定的真实源码编译得到，不读取 `target/` 或缓存中此前生成的文档副本。默认同时生成锁图中非 workspace 成员的依赖 package 文档（写入 `deps/`）。未选中的 workspace 成员仍可参与编译，但不作为外部依赖生成页面。成员与依赖编译共用本次解析已校验的依赖输入（缓存、vendor、本地 path），并按锁图记录的特性编译依赖的 lib target。

`--no-deps` 只为所选包生成文档，不额外生成依赖包页面。例如 `gugu doc -p core --no-deps` 只生成 `core` 的文档，`gugu doc --workspace --no-deps` 则保留所有选中的工作区成员。`--open` 在生成后用系统浏览器打开文档总览。

文本模式下，`gugu doc -q` 直接写出文档，不显示所选包和依赖包的中间检查摘要、机器统计或生成路径。警告和错误仍显示在标准错误流；独立运行 `gugu check -q` 时，检查摘要仍是命令结果。

总览写入成功后，`--format json` 额外输出一条 `doc-generated` 事件。`payload.dir` 是文档目录，`payload.packages` 按总览顺序列出本次生成的包。`--quiet` 不省略这条 JSON 结果；`json-diagnostic-short` 只保留诊断，不输出 `doc-generated`。

文档编译照常输出诊断（含 `missing_docs` lint，见[格式化与代码风格](format-style.md)）。所选包和需要生成文档的依赖包全部编译成功后才写出页面，最后写入总览。任一包编译出错时退出码非 0，不新建文档页，也不覆盖上次成功生成的页面和总览。警告不阻止文档生成。生成模块（`__gugu_` 前缀）不视为对外 API，不参与 `missing_docs`。

### `gugu clean`

默认删除工作区的构建目录，通常是 `target/`。若通过 `--target-dir`、`GUGU_TARGET_DIR` 或配置指定了其他目录，删除的是实际选中的整个目录。使用自定义路径时，应先确认其中只有可重新生成的产物。

`gugu clean --dry-run` 只预览默认清理范围：报告同一个构建目录及其是否存在，不统计目录内的文件，不创建或删除文件，也不处理缓存。与 `--cache`、`--registry` 或 `--all` 组合时以退出码 `2` 拒绝。`--format json` 返回一个 `clean-preview` 事件，`payload.dir` 是选中的路径，`payload.exists` 是当前的存在状态。文本和 JSON 的预览结果不会被 `--quiet` 隐藏；`json-diagnostic-short` 在成功时不输出内容。

| 选项 | 构建目录 | 编译缓存 | registry 依赖缓存 |
| --- | --- | --- | --- |
| 不带清理选项 | 删除 | 保留 | 保留 |
| `--cache` | 保留 | 清理 | 保留 |
| `--registry` | 保留 | 保留 | 清理 |
| `--cache --registry` | 保留 | 清理 | 清理 |
| `--all` | 删除 | 清理 | 清理 |

缓存选项作用于当前配置的缓存根目录，可由 `--cache-dir` 覆盖。清理 registry 来源的依赖缓存不会清理 path 或 Git 来源的依赖条目。

### `gugu add <package>`

向 `gugu.toml` 添加依赖。`--dev` 加入 `[test-dependencies]`，`--build` 加入 `[build.dependencies]`，默认写入 `[dependencies]`。`--optional` 将依赖标记为可选。

`--path` 与 `--git` 互斥。`--rev`、`--branch`、`--tag` 分别指定 Git 提交、分支或标签，只能与 `--git` 一起使用，且最多设置一个。单独传入这些选项或与 `--path` 混用时，命令以退出码 `2` 拒绝，不会退回 registry 依赖或改写清单。

`<package>` 的 `@version` 后缀指定版本约束。即使用 `--path` 或 `--git` 指定来源，显式约束也会写入同一条依赖的 `version` 字段，包括 `@*`。不带后缀时，registry 依赖写入 `version = "*"`，path 和 Git 依赖省略 `version`。实际解析时，所选来源的版本必须满足约束。

`--features <list>` 为这条依赖设置 `features` 数组。按逗号分隔，去掉名称两端的空白，忽略空项，再排序并去重。`--no-default-features` 写入 `default-features = false`；`--default-features` 显式写入 `true`。两者都不指定时省略这一字段，沿用默认启用的规则；同时指定时退出码为 `2`，不改写清单。

`add --features` 只接受[普通 feature 名](packages-builds.md)。例如为 `acme/core` 启用 `simd` 应写 `gugu add acme/core --features simd`，不能写 `--features core/simd`。列表中任一非空名称不合法时，命令以退出码 `2` 拒绝，不改写清单或锁文件。

`add` 在写入前校验包名、推导出的依赖别名、版本约束和清单中的相对路径。非法输入（如 `std`、`owner/std`、`core@`、`core@oops`）或将要写入的依赖表位置已有非表值时，以退出码 `2` 拒绝，保留原清单。此校验不访问 registry，也不要求本地依赖目录已经存在。

`add` 和 `remove` 只修改清单，不直接刷新 `gugu.lock`。要按变更后的清单更新锁文件，运行 `gugu update`。

### `gugu remove <package>`

按清单中的依赖键（有别名时用别名）移除条目。默认移除 `[dependencies]`、`[test-dependencies]` 和 `[build.dependencies]` 中所有同名条目。`--normal`、`--dev`、`--build` 分别限制为上述三个表之一，不能同时使用。

移除操作不改动目标条件依赖、工作区共享依赖或 `gugu.lock`。所选范围没有匹配项时退出码为 `1`；选项冲突时退出码为 `2`。两者都不写入清单。

### `gugu update`

更新锁文件：按当前清单重新抓取 registry 索引候选（不受锁覆盖限制）、重新解析并写回 `gugu.lock`。`-p <owner/name>` 把解析根收窄到指定 package。`--precise <version>` 必须和 `-p` 同用：把指定 package 的 registry 与锁候选收窄到精确版本后重新解析；候选不存在、解析结果不是该版本或清单约束不允许时按错误拒绝。

`update --precise` 中的 `-p` 指定 registry 依赖，解析根仍是全工作区。精确更新使用与普通解析相同的 registry 别名、目标与 feature 选择；同名同版本的 path 或 Git 包不能代替目标 registry 包。离线时可从锁中选择已有候选，不能选择的版本不会改写原锁。

`update --precise` 和 `yank --version`（含 `--undo`）只接受完整的 SemVer，例如 `1.2.3`、`1.2.3-rc.1+build.7`。不接受 `1.2`、`^1.2.3` 或 `1.*` 等版本约束。非法版本在参数解析阶段以退出码 `2` 拒绝，不读取锁文件、不连接 registry。

`update` 和 `update --precise` 都遵守 `--locked`、`--frozen` 和非空 `GUGU_LOCKED`。只读时要求锁文件已存在且重新解析的图与原锁一致；需要新增、删除或改变锁记录时失败。即使一致也不重写文件，保留原有注释和排版。单独的 `--offline` 只禁用网络，不禁止在本地更新锁。

成功后，`--format json` 按解析图顺序为每个选中的 registry 包输出一条 `package-resolve`，没有 registry 包时不输出。只报告实际解析结果，不列出未选中的候选。普通更新和精确更新都保留该结果，即使使用 `--quiet`；文本和 `json-diagnostic-short` 不输出这些事件。字段与输入来源见[发布与生态](publishing-ecosystem.md)。

### `gugu tree`

正向依赖树只以本次选中的包为根，按锁图顺序展示。`-p <package>` 指定单包，`--workspace` 选择全部成员；未指定时，从成员目录启动选当前包，从工作区根启动依次使用 `default-members`、根包或全部成员。本地路径依赖仍作为子节点显示，只有同时被选中时才另列为根。 本身没有依赖的包也可作为选中的根或可达的叶节点显示；若未触及深度上限，其 `truncated` 为 `false`。

`--depth <n>` 从根开始按依赖边数限制深度。`0` 只显示根，不展开依赖或依赖方；仍照常解析锁图，并按包选择、`--invert` 或 `--duplicates` 的规则确定哪些包为根。

文本中每棵树的根用 `└──` 标记。还有同层兄弟的子节点用 `├──`，并用 `│` 贯穿相应的下层缩进；同层最后一个子节点用 `└──`。

每个根独立记录已经访问的包。例如两个根都依赖 `shared` 时，两棵树都会展开它，第一次出现时均为 `repeated: false`。没有子节点或不再展开时，JSON 中的 `dependencies` 是空数组。

在同一棵树中，同一个包通常只展开一次。设置 `--depth` 后，如果后来从更短的路径遇到它，就会按新路径的剩余层数继续展开。例如 `app` 同时依赖 `a` 和 `shared`，`a` 也依赖 `shared`，而 `shared` 依赖 `tip`。`--depth 2` 会在 `app → a → shared` 处停止，但仍会显示 `app → shared → tip`。第二次出现的 `shared` 在 JSON 中仍标为 `repeated: true`。

`gugu tree --duplicates` 找出锁图中同时存在多个版本的包，按包名、版本和来源分别列为根，并反向显示谁引入了各版本。例如 `left` 依赖 `core@1.1.0`，`right` 依赖 `core@2.0.0`，结果中能分别看到 `core@1.1.0 → left` 和 `core@2.0.0 → right`。只想比较版本时用 `--duplicates --depth 0`。

同一版本被多条路径引用，或同一版本来自不同来源，都不构成多版本。某个包名确实有多个版本时，该名称下的所有版本与来源身份都会保留为根，不会把同版本的不同来源合并。可用 `--duplicates --invert <package>` 只检查一个包名。没有符合条件的包时命令成功，文本不输出内容，JSON 的 `roots` 为空数组。

`gugu tree --invert <package>` 以指定包为根，逐层列出直接依赖上一层的包。若 `app` 依赖 `ui`，`ui` 又依赖 `core`，则 `gugu tree --invert core` 显示 `core → ui → app`；加上 `--depth 1` 只显示 `core → ui`。此时 JSON 的 `ui` 节点仍标为 `truncated: true`，其 `dependencies` 为空数组。不论是否限制深度，都不会列出 `core` 自己的依赖或 `app` 的无关依赖。

按锁图中的包名匹配，不用本地别名。同名的不同版本或来源各有一个根；同一包通过多个别名依赖同一目标时，在该目标下一次只列一个直接依赖方。根和依赖方按包身份排序。没有依赖方时仍显示根；找不到包名时退出码为 `2`。文本和 JSON 方向一致，反向查询中 `package-tree` 的 `dependencies` 数组表示直接依赖方。

`--format json` 发布一个 `package-tree` 事件，payload 的 `roots` 数组按 text 树相同的根顺序排列。每个节点至少含 `name`、`version`、`source`、`repeated`、`truncated` 与 `dependencies`；`source.kind` 为 `path`、`git` 或 `registry`，并分别携带 `path`、`url`/`commit`/`tree` 或 `registry` 字段。`repeated` 标记此前已在同一棵树中出现过的节点，`truncated` 标记深度上限截断的节点。`json-diagnostic-short` 不构造或发布展示用的树，但仍解析锁图、校验选择的包和 `--invert` 的根包名；错误按诊断通道输出。

### `gugu vendor`

生成 `vendor/` 目录，见[包、依赖与构建模型](packages-builds.md)。

### `gugu package [--list]`

生成发布归档、文件清单和 package checksum，见[发布与生态](publishing-ecosystem.md)。不改变 registry 状态。一次只能打包一个 package；默认选中多个成员时，用 `-p` 选定唯一 package。归档写到 `<target-dir>/package/<name>-<version>.tar.gz`。无论从 workspace 根还是成员目录执行，默认的 `<target-dir>` 都是 workspace 根下的 `target/`，可通过 `--target-dir`、`GUGU_TARGET_DIR` 或配置覆盖。

`package` 和 `package --list` 都要求显式或继承的 `package.version` 是完整的 SemVer。版本无效时以退出码 `2` 报告清单错误，不生成或覆盖归档。未填版本的本地包仍按 `0.0.0` 处理。

归档内容遵守清单 `include`/`exclude`；默认排除 `target/`、`vendor/`、VCS 元数据、`gugu.lock`、编辑器临时文件、系统文件与常见凭据文件；默认排除始终生效，`include`/`exclude` 均不能恢复这些文件。`gugu.toml`、`build.gg`、显式声明的 `package.readme` 与选中 target 的源码属于受保护集合：无论 `include`/`exclude` 如何配置都进入归档，保证归档可独立解析。

若声明的 `readme` 或 target 入口无法进入归档，`package --list`、`package` 和 `publish --dry-run` 都在写入归档或锁文件前报告清单错误。

`gugu package --list` 和实际归档都跳过嵌套的版本控制目录。例如 `docs/.svn/entries` 不会进入包，`docs/.svn-guide/index.md` 则照常应用 `include`/`exclude`。

`--list` 只列出按相同规则筛选的归档文件，不创建输出目录，不写入或覆盖归档。文本模式按归档顺序逐行打印包内相对路径，使用 `/` 分隔；`--format json` 输出一条 `package-list` 事件，`payload.files` 是同序路径数组。`--quiet` 不省略文件列表。无论是否使用 `--list`，`json-diagnostic-short` 成功时都不输出。

`payload.files` 的各路径是普通 JSON 字符串，包括需要转义的字符；解析 JSON 后得到的路径与归档内的相对路径一致。

打包只收集所选 package，不递归收进带有独立 `gugu.toml` 的子包。归档清单不保留 `[workspace]`，会展开继承的依赖并移除有版本回退的本地 `path` 覆盖；`--list` 和 `publish` 使用同一份文件选择规则。

`package --list`、`package` 和 `publish` 使用相同的缓存目录排除规则。例如在包内设置 `--cache-dir .build-cache` 后，即使 `include = ["**"]`，其中的缓存文件也不会进入包。

用同一工具链比较本地生成的归档时，可在不同输出目录打包并核对完整文件，见[核对本地源归档能否复现](../guide/deployment.md#reproduce-local-source-archive)。

### `gugu publish`

`gugu help publish` 区分“不上传”和“不联网”：`--dry-run` 阻止上传，`--offline` 阻止网络访问，需要纯本地预检时同时使用两者。`gugu help yank` 说明撤回和恢复都需要联网。

实际发布和 `--dry-run` 都检查本次归档中的 `gugu.toml`，要求 `[package]` 显式声明 `owner`、`name` 和完整的 SemVer `version`，且与所选包身份一致。本地省略版本时的默认值 `0.0.0` 不能代替声明；显式填写 `version = "0.0.0"` 是合法的。缺少发布身份不妨碍本地 `package --list` 预览。

离线模式（`--offline`、`--frozen` 或 `GUGU_OFFLINE=1`）只允许 `publish --dry-run`。请求实际发布会在生成归档或更新锁文件之前以退出码 `2` 拒绝。

发布到 registry。清单要求 `[package] publish = true`；path 依赖必须同时声明 registry `version` 回退，Git 依赖必须锁定 `rev`。`--dry-run` 只执行本地和归档视图检查，不上传；`--registry <name>` 选择 registry；`--sign <key>` 读取 base64url 32 字节私钥并按 Protocol v1 消息格式生成发布者签名，随 `X-Gugu-Package-Signature` 头提交。bearer token 取自 `GUGU_REGISTRY_TOKEN` 或用户配置 `registries.<name>.token`，缺失时报 `registry-auth`。发布成功后输出 `publish-result`。

### `gugu yank <owner/name>`

离线模式下，撤回和 `--undo` 都以退出码 `2` 拒绝，不连接 registry。

撤回 registry 中的精确版本：必须提供 `--version <version>`，版本格式与 `update --precise` 相同；`--undo` 恢复可解析状态。yank 不删除归档，不改变 checksum，已有锁文件仍可使用。协议和解析语义见[发布与生态](publishing-ecosystem.md)。

### `gugu login <registry>`

保存 registry bearer token 到用户配置。用位置参数 `<registry>` 选择 registry；`--token-stdin` 从标准输入读取 token，否则读取 `GUGU_REGISTRY_TOKEN`。token 不进入 workspace、清单、锁文件、诊断或日志。

### `gugu cache`

缓存管理子命令：

- `gugu cache clean`：清空编译缓存
- `gugu cache gc`：按 LRU 回收编译缓存
- `gugu cache verify`：校验缓存完整性
- `gugu cache dir`：打印缓存目录路径

`gugu cache dir` 返回实际使用的编译缓存目录，而不是 `--cache-dir` 指定的上层目录。文本模式打印路径；`--format json` 输出一条 `cache-dir` 事件，`payload.dir` 是同一路径。`--quiet` 保留查询结果，`json-diagnostic-short` 不输出成功结果。

`--format json` 下，`cache clean` 报告 `freed_bytes`，`cache gc` 报告 `evicted`、`freed_bytes` 和 `remaining_bytes`，`cache verify` 报告 `checked` 和 `quarantined`。计数与字节数都用整数，`--quiet` 不省略这些事件。校验发现并隔离损坏条目时仍报告统计，退出码为 `1`。`json-diagnostic-short` 不报告统计，隔离条目时改报一条 `cli-error`。

在练习包中分别清理产物和缓存的完整示例，见[为一次构建隔离产物和缓存](../guide/package-build.md#isolated-build-cache)。

### `gugu explain <code>`

解释诊断码或 lint 名。每个已登记诊断码和 lint 都必须提供非空的触发条件与修复建议；编译器内部不变量错误应指引用户报告最小复现。查询忽略首尾空白和 ASCII 大小写差异，例如 `gugu explain ' e0066 '`；结果仍按目录中的登记拼写显示。`gugu help explain` 和 `gugu explain --help` 都列出支持的 lint 名及其对应诊断码：

| 诊断码 | lint 名 |
| --- | --- |
| `E0056` | `large_copy` |
| `E0061` | `unused_must_use` |
| `E0063` | `missing_docs` |
| `E0064` | `unused` |
| `E0065` | `dead_code` |
| `E0066` | `non_snake_case` |
| `E0067` | `non_upper_camel_case` |
| `E0068` | `non_screaming_case` |

用上表的代码或名称查询会得到相同的结果。例如，`gugu explain non_snake_case` 与 `gugu explain E0066` 都返回 `E0066 NonSnakeCase` 及其说明。另有三个仅按名称查询的 lint：`bad_initialism`、`long_line`、`use_order`，它们的 `code` 和 `name` 都是小写的 lint 名。

单项查询和 `--list` 都只查询工具链内置的诊断目录，不要求项目，也不读取用户、工作区或 `--config` 指定的构建配置。配置损坏时仍可查询说明；命令行参数仍按原有规则校验，输出格式仍由 `--format`、`GUGU_FORMAT` 和默认值决定。

文本输出包含诊断码、登记名称和说明；`--format json` 输出为含 `kind: "explain"`、`code`、`name`、`description` 的单个对象，说明与文本输出一致。`json-diagnostic-short` 不输出成功查询结果。未知诊断码或 lint 名以退出码 `2` 失败，两种 JSON 格式都输出 `cli-error`。

`gugu explain --list` 在项目目录外也能列出所有可查询项。诊断码按编号升序排列，带 lint 别名的诊断只列一次，末尾按名称列出仅有名称的 lint。文本模式每行显示一个条目，例如 `E0064 Unused (unused)`。`--format json` 输出一个 `kind: "explain-list"` 对象，`entries` 数组中每项包含与单独查询一致的 `code`、`name`、`description`，另有 `lint` 字段，非 lint 为 `null`，否则为可查询的 lint 名。文本和 JSON 的条目顺序一致；完整 JSON 目录是单行对象，不混入构建或诊断事件。`json-diagnostic-short` 成功时无输出。`--list` 与单条查询参数必须二选一，重复或同时指定以退出码 `2` 失败。

### `gugu version`

打印版本信息，见下文。

### `gugu help [command]`

`gugu help <command>` 与 `gugu <command> --help` 显示同一份帮助，包含完整的 `gugu <command>` 用法、子命令参数和继承的全局选项。例如，`gugu help fmt` 说明 `--check` 只检查不写回、发现差异时退出码为 `1`，以及 `--all` 选择工作区全部成员。查看帮助无需进入项目目录，也不会执行对应命令。

`run`、`test` 和 `bench` 的帮助只展示各自支持的目标选择器。例如，`gugu run --help` 列出 `--bin` 和 `--example`，不列出 `--lib`；`gugu bench --help` 同时列出 `--bench` 和 `--test`，后者选择测试目标中的基准。未列出的不兼容选择器仍须在执行前明确报错，不能悄悄忽略。

命令有下一级时，可继续写子命令名。例如 `gugu help cache dir` 等同于 `gugu cache dir --help`；`gugu help cache clean` 只显示用法，不会清理缓存。成功查询始终显示帮助文本。未知主题返回退出码 `2`，错误中包含完整查询路径。`--format json` 和 `--format json-diagnostic-short` 下，未知主题以 `cli-error` 事件报告。

## 单文件编译模式

`gugu build <file.gg>` 与 `gugu check <file.gg>` 进入单文件模式：

- 输入可使用绝对路径或相对于当前工作目录的路径；`hello.gg` 与 `./hello.gg` 等价，不要求显式写出 `./`。
- 文件必须是合法模块根，可以引用同目录或子目录的其它 `.gg` 文件，形成闭世界。
- 不读取 `gugu.toml`，不解析依赖，不启用 feature，不执行 build.gg。
- 输出到当前目录或 `--target-dir` 指定目录。单文件 `build` 在写出产物前自动创建缺失的目录层级，例如 `gugu build hello.gg --target-dir out/bin` 可直接写入尚不存在的 `out/bin/`。路径中有普通文件阻挡时保留该文件并报告错误。`check` 和源码编译失败的 `build` 不为写出产物创建目录。
- 诊断仍使用统一格式。

文件系统输入与内存单文件输入共用源码逻辑路径校验。推导逻辑路径时，选中的每个路径分量都必须能无损转换为 UTF-8；不能跳过无效分量后把源码登记到另一个名字下。宿主原生分隔符、`.` 与 `..` 由源码层统一规范化，非法逻辑路径报告 `E0006`。Windows 的盘符相对路径（如 `C:main.gg`）与未带盘符的根路径（如 `\src\main.gg`）不能通过删除前缀伪装成普通相对路径。这个规则不改写用于读取文件的物理路径。

该模式用于脚本、示例与底层调试，不用于多 package 项目。

## 输出格式

参数解析失败时，错误格式也只看第一个 `--` 之前的工具选项。单独的 `--format` 后没有值（已到末尾、遇到分隔符或另一个选项）时，仍以用法错误退出，不覆盖已给出的完整格式；没有指定格式则按 `GUGU_FORMAT` 和默认值选择。例如，`gugu run --format -- --format json` 的后半段不能把工具的缺值错误改成 JSON。

### text

默认格式，面向人读。每条诊断渲染为一个多行块：首行是 `级别[诊断代码]: 消息`，位置行是 `  --> 文件:行:列`；能从本次编译的源码快照取回文本时，再附上带行号的源码片段与 `^` 标注，跨行范围逐行标注。缩进、对齐、片段取舍与颜色不是稳定接口；文件、行列、严重级别、诊断代码、消息与可选建议必须出现。颜色遵循 `--color`：错误红色、警告黄色、附注青色，位置行与行号栏蓝色。

同一次编译的文本诊断按报告顺序写入标准错误，相邻诊断块之间以一个空行分隔。没有诊断时不写出空诊断块。

工具链文本错误保留用于定位问题的实际路径，例如未找到 `gugu.toml` 时显示向父目录搜索的起点。凭据仍须脱敏；仅 NDJSON 通道按下文规则隐藏绝对路径，不能将其路径脱敏规则应用到面向人的文本错误。

在文本模式下，`run`、`test` 和 `bench` 的最终结果是程序或运行器的输出。`--quiet` 不输出执行前的编译摘要或机器统计，因而 `gugu run -q` 可直接重定向程序输出，`gugu test -q -- --list` 可逐行读取测试名称。编译诊断仍写入标准错误，显式请求的调试 dump 仍保留。独立 `build` 和 `check` 的最终摘要不受影响。

`build`/`check` 返回成功计划时，机器统计行以目标指令集架构的短名作前缀：x86-64 目标为 `x64:`，AArch64 目标为 `a64:`。该行反映实际代码生成目标，不随宿主平台变化。`build` 成功摘要中的 `image N bytes` 是所选目标镜像格式（ELF、PE 或 Mach-O）的实际镜像字节数，不随宿主平台或交叉编译方向变化。

例如在 x86-64 Linux 上执行 `gugu build --target aarch64-macos hello.gg`，成功摘要按写出的 Mach-O 镜像统计字节数；不能因为 ELF 镜像槽为空而报告 `image 0 bytes`。

### json

NDJSON，每行一个 JSON 对象。信封：

```json
{
  "reason": "compiler-diagnostic",
  "payload": {
    "file": "src/main.gg",
    "line": 1,
    "column": 1,
    "severity": "error",
    "code": "E0001",
    "message": "示例诊断",
    "suggestion": null
  }
}
```

- `compiler-diagnostic`：编译诊断
- `cli-error`：命令行解析或配置诊断
- `scaffold`：`new` 或 `init` 成功创建项目骨架
- `compiler-artifact`：生成物路径
- `build-start` / `build-finish`：构建阶段。`build-finish.payload.success` 同时反映本目标的编译和所需写出操作；写出失败时先发 `cli-error`，再发一次 `success: false` 的 `build-finish`。此时已有的 `image-plan` 仍可用于查看编译计划，不代表产物已写出。
- `test-start` / `test-result` / `test-finish`：测试事件
- `bench-result`：bench 测量
- `package-resolve`：依赖解析结果
- `fmt-diff` / `fmt-result`：格式化检查与结果
- `doc-generated`：API 文档目录和包列表
- `cache-dir`：编译缓存目录
- `cache-clean` / `cache-gc` / `cache-verify`：编译缓存清空、回收和校验统计
- `package-tree`：依赖树结果
- `package-list`：归档文件列表
- `publish-result`：package 发布结果
- `yank-result`：版本撤回结果

`publish`（含 `--dry-run`）和 `yank`（含 `--undo`）在文本与 JSON 模式下都保留一条成功结果事件，`--quiet` 不省略。使用 `json-diagnostic-short` 时，成功不输出结果事件，失败仍报告诊断。

`payload` 字段按 reason 定义，字段可增不可删。诊断 payload 至少含 `file`、`line`、`column`、`severity`、`code`、`message`、`suggestion`。`cli-error` 是没有源码范围的工具链诊断，使用 `message` 和 `suggestion` 字段。

`build` 与 `check` 的 bootstrap 输出按以下顺序发布 `build-start`、零个或多个诊断、`build-finish`。`--quiet` 省略进度事件但保留诊断和最终事件；`json-diagnostic-short` 只发布诊断事件，包括 `compiler-diagnostic` 与 `cli-error`。

成功构建的 `image-plan` 对象包含 `optimization-goal`，值为本次实际选择的 `speed` 或 `size`。

NDJSON 的 `file` 与诊断消息只能包含逻辑相对路径；工作区外的路径使用 `<external>/` 加文件名。诊断、进度和错误 payload 不得包含凭据、token、密码或私钥，检测到敏感键值时使用 `<redacted>`。

路径脱敏必须保留消息中的语言记号：文档注释标记 `///`、`//!` 不是绝对路径，文本与 JSON 诊断都按原样显示这些标记。

`gugu version --format json` 与 `gugu --version --format json` 是版本契约规定的单个 JSON 对象，不使用事件信封；`text` 与两种版本入口输出相同的版本首行。

## 退出码

| 码 | 含义 |
| --- | --- |
| 0 | 成功 |
| 1 | 编译错误、测试失败、目标操作失败 |
| 2 | 命令行用法错误：未知参数、歧义 target、找不到清单、非法参数组合 |
| 101 | 工具链内部错误（panic、断言失败、不可恢复 I/O） |

脚本可以用退出码区分「代码有错」与「参数有错」。

`run`、`test` 与 `bench` 等待每个执行的镜像结束，非零退出或异常终止必须报告产物路径与进程状态，并保留非零退出码。Windows 异常码按完整 32 位值透传，即使其有符号表示为负数也不能当作成功；没有普通退出码的信号终止返回 `1`。一次执行多个 target 时保留首个非零退出码，后续成功不能覆盖此前失败。build task 失败同样使构建返回非零，不得只打印错误后报告成功。

## 配置文件

配置文件为 TOML，路径按优先级：

1. `--config <path>` 显式指定
2. workspace 根 `.gugu/config.toml`
3. 用户配置目录 `config.toml`（见[包、依赖与构建模型](packages-builds.md)的目录规则）

后加载的覆盖先加载的；同一文件内后出现的键覆盖先出现的。

可多次指定 `--config`。显式配置按命令行从左到右的顺序加载，不因子命令层级而分组。例如 `gugu --config base.toml check --config=local.toml` 先加载 `base.toml`，再用 `local.toml` 覆盖其中明确指定的键。即使后面还有配置文件，前面的文件缺失或格式错误也会报错。`--` 后的同名参数不参与配置加载。

支持的键：

```toml
[build]
target = "x86_64-linux"
opt-level = "speed"
jobs = 8

[cache]
dir = "/path/to/cache"
max-size = "10GiB"

[registry]
default = "public"
allowed = ["public"]
require-signature = false
deny-yanked = false

[registry.trusted-keys]
"<key-id>" = "<base64url-32-字节公钥>"

[registries.public]
index = "https://registry.example.com/index/"
api = "https://registry.example.com/api/v1"
# 可选：透明镜像与凭据；token 只允许写在用户配置。
# mirror = "https://mirror.example/index/"
# token = "..."

[permission]
enabled = true
read-allows = ["/usr/include/**"]
```

环境变量覆盖配置文件：`GUGU_BUILD_TARGET`、`GUGU_CACHE_DIR`、`GUGU_REGISTRY_DEFAULT` 等，命名规则为 `GUGU_` + 配置路径大写、点转下划线。

## 环境变量

| 变量 | 含义 |
| --- | --- |
| `GUGU_CACHE_DIR` | 覆盖缓存根目录 |
| `GUGU_CONFIG_DIR` | 覆盖配置目录 |
| `GUGU_DATA_DIR` | 覆盖数据目录 |
| `GUGU_TARGET_DIR` | 覆盖 workspace target 目录 |
| `GUGU_BUILD_TARGET` | 默认目标名 |
| `GUGU_REGISTRY_DEFAULT` | 默认 registry 名称或 URL |
| `GUGU_REGISTRY_ALLOWED` | 允许的 registry 名称，逗号分隔 |
| `GUGU_REGISTRY_REQUIRE_SIGNATURE` | 非空等价 `--require-signature` |
| `GUGU_REGISTRY_DENY_YANKED` | 非空等价 `--deny-yanked` |
| `GUGU_REGISTRY_TOKEN` | registry bearer token，优先于用户配置中的 `registries.<name>.token` |
| `GUGU_OFFLINE` | 非空等价 `--offline` |
| `GUGU_LOCKED` | 非空等价 `--locked` |
| `GUGU_FORMAT` | 默认输出格式 |
| `GUGU_COLOR` | 默认颜色策略 |

`GUGU_RUNTIME_*`、`GUGU_BACKTRACE` 和运行时诊断变量由已编译程序的 rt0 读取，不是工具链配置，不参与依赖解析或编译缓存 key。工具链只负责在 `gugu run` 中传递它们；具体变量和优先级见[运行时与运维语义](runtime.md)。

## `gugu version` 输出

以下为带提交信息的示例。若构建时未提供提交哈希或日期，对应字段为 `unknown`。`host` 是编译器所在平台；`llvm` 为 `not-used`，表示编译器使用内置后端。

```text
gugu 0.1.0 (commit 8f3c2a1 2026-08-31)
host: x86_64-linux
unicode: 18.0.0
llvm: not-used
```

`--format json` 时：

```json
{
  "version": "0.1.0",
  "commit": "8f3c2a1",
  "commit-date": "2026-08-31",
  "host": "x86_64-linux",
  "unicode": "18.0.0",
  "llvm": "not-used"
}
```

版本字符串、commit 与 `unicode` 共同构成编译器构建身份，进入编译缓存 key。`unicode` 标识工具链在宿主上使用的字符和大小写数据版本，当前为 `18.0.0`。规范化与分段依赖表的实际版本也进入构建身份。

要确认**编译后程序**使用的文本表版本，请在程序中读取 `std.text.unicode_version()`。当前标准库随程序交付的大小写、规范化和分段数据为 `17.0.0`，所以这个结果与 `gugu version` 的 `unicode` 字段不同。

## 开发接口 {#development-interface}

`-Z <flag>` 不是稳定用户接口。仅当环境变量 `GUGU_INTERNAL_OPTIONS=1` 时接受；未启用内部选项或 flag 不在下表时，命令行解析以退出码 `2` 失败，不进入编译。

| flag | 行为 |
| `dump-gir` | `text`：在编译摘要前向 stdout 打印 generic GIR 稳定 dump。`json`：发布 `gir-dump` 事件，payload 含 dump 文本。`json-diagnostic-short` 不 dump。 |
| `dump-lir` | `text`：在编译摘要前向 stdout 打印已通过结构 verifier 的 LIR 稳定 dump。`json`：发布 `lir-dump` 事件，payload 含 dump 文本与指纹。`json-diagnostic-short` 不 dump。 |
| `dump-runtime` | `text`：打印 runtime raw 契约（size class、消息字段、grace、账本、协程 record offset、stack arena/cache、context 片段入口、调度容量与需求视图、等待源/wait-node/select scratch 契约）的稳定 dump。`json`：发布 `runtime-dump` 事件，payload 含 dump 文本与契约指纹。`json-diagnostic-short` 不 dump。 |

GIR 的每个函数体以独占一行的 `body owner=<名称> kind=...` 开头。`owner` 是定义的短名，不保证跨模块或方法唯一。读取 dump 时应匹配完整的名称字段，不能用 `main` 的前缀匹配 `main_error`，也不能靠输出顺序区分同名定义。

dump 文本由 compiler 在进程内生成，不依赖真实子进程，也不含地址、宿主绝对路径或线程编号。

## 与语言规范的交叉引用

- 诊断位置格式见[概述](overview.md)。
- lint 级别与 `#[allow]` 等属性见[词法结构](lexical.md)。
- 规范排版与风格 lint 见[格式化与代码风格](format-style.md)。
- target 种类、feature、锁文件、缓存与 build task 见[包、依赖与构建模型](packages-builds.md)。
- registry 协议、发布、checksum、签名、yank、offline 与 vendor 见[发布与生态](publishing-ecosystem.md)。
- 目标名与平台 ABI 见[平台与 ABI 参考](platform-abi.md)。
- 测试 harness 与 bench 见[测试](testing.md)。
- `std.env.args`、`std.env.vars` 与运行时控制环境见[标准库](standard-library.md)和[运行时与运维语义](runtime.md)。
