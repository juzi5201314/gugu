# 包、依赖与构建模型

本章规定 Gugu 项目的清单、workspace、package、target、依赖解析、feature、锁文件、构建任务、缓存与 vendor 模型。package 归档、registry 协议、发布、校验和、签名、yank、离线和供应链策略见[发布与生态](publishing-ecosystem.md)。语言模块和可见性见[声明与模块](declarations.md)，闭世界编译和目标镜像见[程序与编译模型](program-model.md)。

Gugu 的项目模型参考 Cargo，依赖下载与编译缓存参考 Go，但不照搬 Rust edition、多 profile、任意 shell build script 或 Go 的模块路径导入。规范中的路径都先按所在清单目录解析，再规范化为不含 `.`、`..` 和符号链接歧义的绝对路径；写入清单或锁文件时必须使用 `/` 分隔的相对路径或规范 URL。

项目源码的逻辑路径相对 package 根，以 UTF-8 表示并使用 `/` 分隔。宿主文件系统的目录分隔符在形成逻辑路径时转换，与编译目标平台无关；Windows 宿主的 `src\main.gg` 因而对应逻辑路径 `src/main.gg`。相对路径不能无损转换为 UTF-8、包含绝对根或盘符、越过 package 根，或规范化后仍含反斜杠时，必须拒绝；Unix 文件名中的字面反斜杠不作为目录分隔符接受。
源码路径在所有宿主上统一拒绝 ASCII 盘符前缀；在消除 `.`、`..` 的过程中，当前包根位置出现的盘符也必须立即拒绝，不能等后续分量消除它。例如 `C:main.gg`、`./C:main.gg`、`src/../C:main.gg` 与 `C:/../main.gg` 都无效。非盘符形式的冒号（如 `version:1.gg` 和生成源码路径 `src/main.gg::exp1/0`）不因此被禁止。

## 术语与层级

层级固定为：

```text
workspace
└── package
    ├── lib / bin / test / bench / example target
    ├── staticlib / cdylib 导出产物
    └── .gg module
```

- **workspace**：共同解析、构建和测试的一组 package，共享一个 `gugu.lock`、一个 workspace `target/` 视图和根级配置。
- **package**：由一个 `gugu.toml` 描述的发布与依赖单元。package 可以有多个 target。
- **target**：一次闭世界编译的入口及产物种类。每个 bin/test/bench/example/C 导出 target 分别形成自己的闭世界。
- **module**：一个 `.gg` 文件。模块路径相对其 target 源码根解析。
- **package ID**：`source + 规范包名 + 精确版本`。path package 的 source 是规范绝对路径，Git package 的 source 包含规范仓库 URL 与锁定 commit，registry package 的 source 是 registry 身份。
- **host graph**：为当前宿主平台编译并执行 `build.gg` 的依赖图。
- **target graph**：为目标名编译进普通程序或测试的依赖图。

外部 package 只有被当前 package 直接声明为依赖后才能在源码中使用；传递依赖不会自动进入名称解析作用域。

path 依赖的公开函数与公开常量、类型遵循相同的模块和可见性规则：可以通过完整模块路径调用，
通过子模块的 `use` 导入，也可以通过库入口的 `pub use` 重导出后调用；这些入口必须保留同一函数定义身份。
依赖别名开头的完整路径无需额外导入该模块：`libpkg.inner.triple`、`libpkg.inner.FACTOR` 和 `libpkg.inner.Point` 分别解析到该依赖子模块的公开函数、常量和类型。路径只使用当前 package 的依赖别名表，不能越过私有声明或私有导入。

## 清单发现与格式

清单文件名固定为小写 `gugu.toml`，锁文件名固定为小写 `gugu.lock`。二者使用 TOML。工具从当前目录向父目录查找最近的 `gugu.toml`；到文件系统根仍未找到时，除显式接收单文件的底层编译命令外，项目命令失败。

未找到清单时，查找起点是规范化后的起始目录；从既有文件发现项目时，起点是该文件所在目录。错误保留这个起点，不会因向上搜索而变成文件系统根。起始路径本身不存在时仍报告文件系统错误。

同一次项目发现中，入口 package 和 workspace 根的名称、目标声明与继承字段使用确定归属时读到的清单内容。重新发现项目时会重新读取清单。这个约定不意味着所有成员文件或源码目录都在同一时刻读取。

同一根清单提供的 `[workspace.package]` 字段在所有从该根继承的成员中一致，不因从哪个成员启动而另读根清单。中途只含 `[package]` 的清单不截断向上查找；若成员自身或更近的祖先已声明 workspace，仍使用就近的工作区字段。

`gugu.toml` 不记录 edition、语言版本、最低工具链版本或清单格式版本。源码始终按当前编译器理解的语言规范解释；旧 package 需要自行迁移。编译器完整构建身份仍进入编译缓存 key，但不写入锁文件。清单中未知的核心表或字段是错误；外部工具数据只能放在 `[metadata.<tool>]` 下，核心工具保留但不解释该内容。

一个普通 package 的清单可以写成：

```toml
[package]
owner = "acme"
name = "demo"
version = "0.1.0"
description = "示例程序"
license = "MIT"
repository = "https://example.com/acme/demo"
publish = true
default-run = "demo"
include = ["src/**", "assets/**"]
exclude = ["assets/raw/**"]

[dependencies]
"acme/json" = "1.2"
http = { package = "net/http-client", version = "^2.1", features = ["tls"] }

[test-dependencies]
check = { package = "tools/check", version = "0.4" }

[features]
default = ["cli"]
cli = []
tls = ["http/tls"]

[lib]
path = "src/lib.gg"
artifacts = ["gugu"]

[[bin]]
name = "demo"
path = "src/main.gg"
required-features = ["cli"]
```

`package.name` 是当前 package 的短名；`package.owner` 与短名组成 registry 规范名 `owner/name`。发布到 registry 时二者都必须存在；只供本地 path 使用且 `publish = false` 的 package 可以省略 owner。`package.version` 使用 SemVer 2.0.0；本地未写时为 `0.0.0`，发布时必须显式填写。

锁文件和 `gugu tree` 中的完整版本文本保留已有的预发布和构建后缀，例如 `1.2.3-rc.7+ci.0001` 中的大小写、点分段与 `0001` 不变。显示构建后缀不表示它参与版本约束匹配。

项目发现时检查显式填写或从工作区继承的包版本。版本必须包含完整的 `major.minor.patch`，可附预发布标识和构建元数据。`1.2` 可以是依赖的版本要求，但不能作为包自身的版本。

owner 和短名分别只能含小写 ASCII 字母、数字和 `-`，长度为 1–64，不能以 `-` 开头或结尾。`std` 保留给标准库，不能用作 package 短名或依赖别名。registry 在自身范围内保证 `owner/name` 唯一。依赖别名必须是合法 Gugu 标识符；未显式写别名时，规范包名最后一段把 `-` 换成 `_` 得到默认别名，冲突时必须显式改名。

`authors`、`description`、`license`、`repository`、`homepage`、`documentation`、`readme`、`keywords`、`categories` 和 `[metadata.<tool>]` 是发布元数据，不影响编译缓存，除非 build.gg 显式读取并登记相应清单输入。`publish = false` 禁止发布。

未写字段时采用以下默认：`publish = true`；所有 `auto-* = true`；lib 的 `artifacts = ["gugu"]`；target 的 `required-features = []`；test 与 bench 的 `harness = true`；依赖的 `default-features = true`、`optional = false`。只有一个 bin 时它是隐式 default-run；存在多个 bin 且未写 `default-run` 时，无 target 参数的 run 命令报歧义。没有 owner 的 package 只能作为 path package，不能发布。

## Workspace

根清单可以同时是根 package 和 workspace，也可以只有 `[workspace]` 而成为虚拟 workspace：

```toml
[workspace]
members = ["packages/*", "tools/codegen"]
exclude = ["packages/legacy"]
default-members = ["packages/app"]

[workspace.package]
owner = "acme"
license = "MIT"
repository = "https://example.com/acme/mono"

[workspace.dependencies]
json = { package = "acme/json", version = "1.2" }

[workspace.lints]
unused = "warn"
```

成员只来自 `workspace.members` 展开后减去 `exclude` 的结果。glob 展开按规范相对路径排序；同一路径匹配多次只算一个成员。`exclude` 允许指定不存在的目录或 glob 模式；`members` 模式若无法匹配任何目录则是配置错误。path 依赖不会自动成为 workspace 成员，workspace 外的 `gugu.toml` 也不会因位于子目录而自动加入。成员路径必须位于 workspace 根之下且最终指向恰好一个清单。

`members`、`exclude` 和 `default-members` 按实际目录名逐级匹配。 模式以 `/` 分隔；空模式、空分量、开头的 `/`、反斜杠、`.` 或 `..` 分量均是配置错误。精确分量与通配分量都区分大小写，普通文件和符号链接不参与目录匹配。`*` 匹配单个分量内的任意文本，独立的 `**` 可以匹配零层或多层目录。再次发现工作区时重新读取目录，新加入的匹配成员无需修改根清单即可生效。

相邻的 `**` 等价于一个 `**`。多个 `**` 之间隔着其它分量时，同一路径也可能有多种匹配方式。例如 `apps/**/pkg/**/app` 中的 `pkg` 可以匹配 `apps/pkg/a/pkg/app` 的两处目录名，但这个目录只返回一次。这个规则同样适用于 `exclude` 和 `default-members`。

通配符只在模式一侧有特殊含义。在允许目录名含星号的平台上，目录名里的星号和其它字符一样可以被通配符匹配。例如 `packages/*` 能匹配 `packages/*app`，`packages/a*b` 也能匹配 `packages/a*libb`。

完整工作区的包按以 `/` 分隔的整条相对路径排序，例如 `a-b` 排在 `a/b` 之前，不按各级目录名分别比较。比较使用该 UTF-8 路径的字节顺序，不按宿主地区设置排列，也不会折叠大小写或改写各目录名。根清单同时也是包时，其相对路径为空，因此排在所有成员之前。`default-members` 选出的包沿用同一顺序，重复匹配只保留一次；指定未纳入工作区的目录仍然报错。

单个模式的展开结果在校验成员之前也按上述完整相对路径排序。若同一模式选出多个没有清单的目录，或多个未纳入工作区的默认成员，先报告此顺序中的第一个错误目录；例如 `**/bad` 同时选中 `a-b/bad` 和 `a/bad` 时，先报告 `a-b/bad`。模式列表之间仍按清单中的书写顺序处理。

成员可用 `{ workspace = true }` 继承 `[workspace.package]` 字段、`[workspace.dependencies]` 条目和 `[workspace.lints]`。成员不能覆盖已经继承的 source、版本约束或 lint 级别后再声称继承；需要不同值时必须完全写出本地条目。依赖 feature 可以在继承条目上追加，不能删除根条目启用的 feature。

未显式写 `workspace = true` 的依赖只使用该处的声明。即使工作区根有同一别名，也不会补充或替换本地声明的来源、版本或 feature。

两个成员继承同一个本地路径依赖的可运行例子，见[在工作区共享依赖声明](../guide/package-build.md#workspace-shared-dependency)。

`[package]` 可显式继承 `owner`、`version`、`description`、`license`、`repository`、`homepage`、`documentation`、`readme`、`authors`、`keywords` 和 `categories`。只有写了 `{ workspace = true }` 的字段取自 `[workspace.package]`，不自动填充未写的字段。继承标记不能与本地值混用；缺少对应根字段、标记不为 `true` 或根值类型不符都会报清单错误。包名和发布开关不能继承。工作区根同时也是包时同样适用。

workspace 共享根目录的 `gugu.lock` 和 `target/`。在根执行命令时，若有 `default-members` 就选择它；没有该字段且根清单同时是 package，就只选择根 package；虚拟 workspace 默认选择全部成员。在成员目录执行命令时，默认只选择当前成员 package。`-p <owner/name>` 或 `--workspace` 覆盖默认选择；`--workspace` 会选择包括根 package 在内的全部成员。`-p` 按包名而不是成员目录名选择：短名仅在唯一匹配时可用，`owner/name` 按完整名称精确匹配。package 名称或 target 名称产生歧义时必须要求更完整的选择参数。

根级 `[patch.<registry>]`、workspace 依赖和 lint 只在 workspace 根生效；成员中的对应根级表是错误。语言没有 profile 表。

## 默认源码布局与 Target

在没有显式 target 表或未关闭相应自动发现时，工具按以下路径建立 target：

| 路径 | target |
|------|--------|
| `src/lib.gg` | 唯一普通 lib |
| `src/main.gg` | 名为 package 短名的默认 bin |
| `src/bin/<name>.gg`、`src/bin/<name>/main.gg` | 命名 bin |
| `tests/<name>.gg`、`tests/<name>/main.gg` | 独立 test target |
| `benches/<name>.gg`、`benches/<name>/main.gg` | 独立 bench target |
| `examples/<name>.gg`、`examples/<name>/main.gg` | 独立 example target |
| package 根 `build.gg` | 唯一 host build task |

同名的文件形式与目录形式同时存在是错误。`auto-lib`、`auto-bins`、`auto-tests`、`auto-benches`、`auto-examples` 和 `auto-build` 可以分别关闭自动发现。显式 target 路径相对 package 根；两个 target 不能拥有同一 target 名与种类。显式 `path` 可直接位于 package 根（如 `main.gg`），其源码根为 package 根本身。target 自动发现与冲突检查会忽略构建输出目录 `target` 及隐藏目录。扫描同一目录时，先按宿主的原生文件名排序再逐项检查；不会按目录枚举返回的先后挑选首个无效入口。

例如，`src/bin/target/main.gg` 和 `src/bin/.scratch/main.gg` 不会生成 bin；同级的普通文件 `src/bin/target.gg` 仍会生成名为 `target` 的 bin。`tests/`、`benches/` 和 `examples/` 也遵循这一目录过滤规则。

从文件名推导 target 名时只去掉最后一个 `.gg`。例如，`src/bin/tool.gg.gg` 推导出含有点的 `tool.gg`，不能作为合法 target 名，不会自动缩成 `tool`。只指定 `path` 而省略 `name` 的显式 target 也按最后一个扩展名取文件主名。

自动发现的 target 入口先按宿主目录分隔符转换为 `/` 分隔的 package 相对路径，再执行入口校验；显式清单中的 `path` 必须直接使用 `/`，在 Windows 宿主上也不能写反斜杠。

编译本地 package 的每个 target 时，先从源码根排除其它可执行 target 的入口与专属子目录。文件入口 `tests/a.gg` 对应 `tests/a/`，目录入口 `tests/a/main.gg` 对应其所在目录；源码根本身不算专属目录。当前入口、同根的库入口和共享模块仍然可用。例如 `src/main.gg` 与 `src/bin/tool.gg` 都能使用 `src/lib.gg` 和 `src/util.gg`，但单独编译其中一个 bin 不要求另一个入口也能通过语法检查。清单、路径与模块冲突仍在发现整个 package 时检查。

把 lib 作为依赖装入时，同样排除已验证输入中存在的其它可执行 target 的入口与专属子目录；自动发现开关、显式路径和共享源码规则与本地 target 一致，未启用所需 feature 的附属 target 也保留其源码归属。只考虑已验证输入中存在的附属入口，不从宿主补读未随依赖提供的入口；缺少附属入口不能使其同名目录内的普通源码消失。所选 lib 与附属 target 的入口都必须指向文件，不能把末尾的 `/` 或 `/.` 归一化掉，或把普通文件当作祖先目录来制造入口。清单入口首部或中间的 `.` 分量与重复的 `/` 可以归一化，如 `./api/./mod.gg` 仍指向 `api/mod.gg`；反斜杠在所有宿主上仍须拒绝。所选 lib 入口仍必须存在且是 `.gg` 文件，即使使用默认的 `src/lib.gg` 也遵循相同的文件入口校验；发布归档的完整性校验与本地项目的 target 校验不因此放宽。

发现 package 时，多个 target 共享的同一源码根只检查一次模块冲突。需要检查多个不同的源码根时按路径顺序进行，不按 target 的种类或名称改变首先报告的冲突。

`[lib]` 最多一个，默认名是 package 短名把 `-` 换成 `_`。`artifacts = ["gugu"]` 表示它作为其它 Gugu package 的普通依赖入口；还可以包含 `staticlib`、`cdylib`，把该 lib 中的 `pub extern "C"` 导出写成平台静态库或共享库。`staticlib` / `cdylib` 只稳定 C ABI，不形成可在运行时加载新 Gugu 类型的动态库。

`[[bin]]`、`[[test]]`、`[[bench]]`、`[[example]]` 至少接受 `name`、`path`、`required-features`。Test 与 bench target 默认 `harness = true`，分别收集 `#[test]` 与 `#[bench]`；可以显式写 `harness = false`，此时它是必须提供 main 的普通测试或 benchmark 可执行程序，仍保留对应的 cfg 与依赖解析域。Example 是普通可执行入口，只有显式选择或相应工具命令才运行。`required-features` 列出的 feature 没有全部启用时，该 target 不进入默认选择（lib+bin 或 all-targets）；显式按名选择时也失败，诊断列出该 target 在对应依赖域中尚未启用的必需 feature，而不是报告目标不存在。可通过 `--features` 或 `--all-features` 启用这些 feature。例如，`required-features = ["cli", "trace"]` 的 bin 已经通过默认 feature 启用了 `cli` 时，只会报告缺少 `trace`，可用 `gugu check --bin <name> --features trace` 补上。请求未在当前 package 声明的 feature 属于命令行错误（退出码 2）。

为附带的 bin 指定必需的 feature、同时保留普通默认入口的完整配方见[给附带工具设置 feature 开关](../guide/package-build.md#feature-gated-bin)。

普通 bin/example 和 `harness = false` 的 test/bench 必须提供合法 main；默认 test/bench 不调用用户 main。bin/test/bench/example 可以使用同 package lib 的公开 API，但不能借此访问 lib 的模块私有项。内联 `#[test]` / `#[bench]` 仍可以访问其所在模块的私有项。具体 harness 见[测试](testing.md)；库包中示例的检查、运行和构建见[包与构建教程](../guide/package-build.md#package-examples)。

## 依赖声明与别名 {#dependency-declarations}

依赖声明中的包名同样遵循 package 的短名和 `owner/name` 规则；用 `package` 指定包名时，声明的键作为别名。派生别名也不能是 `std`，包括测试、构建和按目标条件选择的依赖。 同一依赖域和同一目标条件（包括无条件）中的规范化别名必须唯一，即使原始声明键不同、当前条件未启用或依赖尚未激活。冲突须报告两个声明键和规范化别名，要求显式改名；不得由 resolver 丢弃或合并其中一项。不同域和不同目标条件仍按各自范围解析。

依赖有三种语义范围：

- `[dependencies]`：普通 target graph，可传递进入依赖闭世界。
- `[test-dependencies]`：只进入 test、bench 和 example 的 test graph，不传播给当前 package 的消费者。
- `[build.dependencies]`：只为宿主平台编译 `build.gg`，不进入任何 target graph 或最终镜像。

目标条件依赖写在 `[target.'cfg(...)'.dependencies]` 和 `[target.'cfg(...)'.test-dependencies]`；build task 的宿主条件依赖写在 `[build.target.'cfg(...)'.dependencies]`。前两者按目标名求值，最后一项按宿主目标名求值。条件中的 cfg 名称必须来自规范目标键，不能由同一 package 的 build.gg 反向改变依赖解析。

清单条件用 `target_os` 和 `target_arch` 匹配操作系统和架构；Gugu 源码中的 `#[cfg]` 则写 `os` 和 `arch`。例如清单写 `[target.'cfg(target_os = "windows")'.dependencies]`。两个本地依赖的示例见[按目标选择本地依赖](../guide/package-build.md#target-local-dependencies)。

清单条件可使用 `true`、`false`，也可用 `all(...)`、`any(...)` 和 `not(...)` 组合。空 `all()` 为真，空 `any()` 为假，`not` 必须恰好接收一个条件。等值匹配只接受 `target`、`target_arch`、`target_os`、`target_env`、`target_family` 和 `target_pointer_width`；值必须是双引号包围的 ASCII 字符串，不支持转义。

`target`、`build.target`、各条件对应的条目及其中的依赖表，以及 `build.dependencies`，一旦声明就必须是 TOML 表。空表合法；字符串、数组等不能当作空表跳过。检查清单结构时不按当前平台过滤条件，错误指出对应的完整字段路径，并在更新锁文件前报告。

依赖表中的 `package`、`registry`、`path`、`git`、`rev`、`branch`、`tag` 应为字符串；`default-features`、`optional`、`workspace` 应为布尔值；`features` 应为字符串数组。类型错误必须定位到依赖名和字段，不得当作字段缺失而改选 registry 或套用默认值。继承时也检查根条目，不能通过成员覆盖掩盖类型错误。

Registry 依赖：

```toml
[dependencies]
"acme/json" = "1.2"
json = { package = "acme/json", version = "~1.2", registry = "private" }
codec_v2 = { package = "acme/codec", version = "^2", default-features = false, features = ["simd"] }
```

Path 依赖：

```toml
[dependencies]
core = { path = "../core" }
core_dev = { package = "acme/core", version = "1.4", path = "../core" }
```

Git 依赖：

```toml
[dependencies]
parser = { git = "https://example.com/acme/parser.git", rev = "8f3c1a2b4d5e6f708192a3b4c5d6e7f8091a2b3c" }
parser_dev = { git = "https://example.com/acme/parser.git", branch = "next" }
```

`version`、`path`、`git` 是 source 选择；`path`/`git` 可以同时带 registry `package + version` 作为发布回退。`git` 的 `rev`、`tag`、`branch` 最多写一个；锁文件总是记录解析后的完整 commit 与规范 tree hash。发布归档允许 Git 依赖，但必须显式写不可变 `rev`；tag、branch 和裸仓库默认分支在发布时是错误。Path 依赖发布时必须同时存在 registry package/version 回退，打包后移除本地 path 覆盖。

清单依赖 `path` 与锁文件 path source 在所有宿主上都拒绝 ASCII 盘符前缀，包括 `C:dep` 这类依赖当前盘符目录的路径和 `C:/dep` 这类绝对路径；`../dep` 等普通相对路径仍按既定基址解析。

同一个 package ID 可以被多个别名引用，但只解析和编译一次。依赖图中同一 owner/name 的不兼容版本可以并存；源码若要直接使用多个版本，必须给每个版本不同别名。别名只改变名称解析入口，不改变 package ID、类型身份或锁文件节点。

package 依赖图、host build graph 和 target graph 都禁止循环。测试依赖不能反向成为普通依赖，build 依赖不能引用正在构建的 target 产物。

## SemVer Resolver

依赖声明 `"acme/core" = "1.2"` 与 `"acme/core" = { version = "1.2" }` 等价。普通、测试、构建和按目标条件声明的依赖，以及从 `workspace.dependencies` 继承的依赖都遵循这条规则。继承字符串简写时，成员附加的 `features` 等字段仍然生效；与继承表写法一样，成员不能另行指定包名、来源或版本要求。空字符串、非法版本要求、非字符串的 `version` 或者既不是字符串也不是表的依赖声明都是清单错误，不能按 `*` 解析。

版本要求采用 Cargo 风格的 SemVer：

- 未写运算符时按 caret 解析，即使写全三段也不是精确固定。`1.2.3` 等价于 `^1.2.3`，接受 `>=1.2.3, <2.0.0` 中的稳定版；只接受该版本须写 `=1.2.3`。
- 支持 `^`、`~`、`>=`/`>`/`<=`/`<`、逗号交集、`=精确版本` 和 `*`/`1.*` wildcard。
- 关系运算符按写出的精度比较。对稳定版，`>1.2` 排除整个 `1.2.*`，`<=1.2` 则包含整个 `1.2.*`；`=1` 匹配主版本 1。
- 带数字前缀的通配符不覆盖显式运算符：`>=1.2.*` 等价于 `>=1.2`，而 `1.2.*` 等价于 `=1.2`。单独的 `1.2` 仍按 caret 解析。
- tilde 固定写出的前一至两段，`~1.2` 不越过 `1.2`。
- 通配符 `*`、`x` 和 `X` 等价。单独的 `*` 不能再带运算符、后缀或交集项。有数字前缀时，通配符只占据 minor 或 patch 位置，后续不能再出现数字分量。允许 `1.*.*`、`1.2.x`，拒绝 `1.*.2`、`1.2.3.*`。预发布与 build 后缀都要求完整的三段数字版本，不能附在缩写或通配符后。
- caret 的兼容前缀截至最左侧非零分量，若全为零则保留写出的位数。例如 `0.2.1` 接受 `0.2.8` 而不接受 `0.3.0`，`0.0.1` 不接受 `0.0.2`，`0.0` 则接受 `0.0.2`。
- 预发布版本只有要求显式包含兼容预发布标识时才作为候选。
- 交集中的每一项仍须单独成立。与缩写比较项数字前缀相同的预发布版不能按正式版判等；即使有别的预发布条件，caret 与 tilde 也不能越过固定的数字前缀。例如 `^1.2.3, >=2.0.0-rc` 不接受 `2.0.0-rc`。
- 预发布标识按点分段比较。纯数字段按十进制数值比较，不受主版本号等分量的整数位宽限制，且始终排在非纯数字段之前；非纯数字段按 ASCII 字节比较。公共段相同时，段数较少者在前；同一版本的正式版在所有预发布版之后。
- build metadata 不参与 SemVer 优先级或约束匹配，`=1.2.3+one` 也匹配 `1.2.3+two`。需要在有序集合中保留这些不同的完整版本时，同优先级的键按规范版本文本的字节顺序区分，比较时保留分段符号。例如 `1.2.3+a-` 排在 `1.2.3+a.b` 前，因为 `-` 的字节小于 `.`。这不改变上述兼容判断。

Resolver 对每个 source + owner/name 优先选择满足全部兼容约束的最高非撤回版本，并尽量统一兼容要求。若同一兼容范围的要求无法统一则报错；互不兼容的版本范围可以得到多个 package ID。选择顺序、回溯顺序和 registry 返回顺序不能改变最终解析图。每个完整候选依赖图必须先通过无环校验再参加版本选择；含环的候选图应被拒绝并继续回溯其它可用版本，只有不存在满足约束的无环图时才报告解析失败。

Registry 的 yanked 版本不参与新解析；若已存在于有效锁文件中则可以继续使用，显式 update 会尝试移出。精确版本要求也不能绕过新解析的 yanked 限制。具体 yank API、警告和严格策略见[发布与生态](publishing-ecosystem.md)。

workspace 根可用 `[patch.<registry>]` 将某个 registry package 临时替换为 path、Git 或另一 registry source。patch 参与整个 workspace 解析并写入锁；成员不能定义 patch。不提供 `replace` 或 resolver 版本开关。

## Feature

Feature 是 package 自己定义的、只能增加能力的命名集合：

```toml
[features]
default = ["json"]
json = ["dep:serde"]
full = ["json", "http/tls"]

[dependencies]
serde = { package = "data/serde", version = "1", optional = true }
http = { package = "net/http", version = "2", default-features = false }
```

Feature 名非空，只能含小写 ASCII 字母、数字、`_`、`-`，首尾必须是字母或数字。例如 `3d`、`fast_mode`、`async-2` 合法，`Fast`、`_fast`、`fast-` 不合法。该规则适用于 `[features]` 的键、隐式 feature、目标的 `required-features` 和依赖的 `features` 数组。

`default` 是普通保留 feature；依赖未写 `default-features = false` 时自动启用。`[features]` 的值可以引用本包 feature，也可以用 `alias/feature` 启用依赖 feature，或用 `dep:alias` 启用可选依赖而不把该依赖名隐式暴露成同名 feature。清单即使没有启用该引用，也会检查本包和转发的 feature 名是否合法；其中的 `alias` 仍按依赖别名规则解释。

隐式 feature 使用依赖的实际别名。例如 `"acme/json-lib" = { version = "1", optional = true }` 提供 `json_lib`。可以用 `--features json_lib`、`--all-features` 或另一个 feature 的引用来启用；从工作区继承的可选依赖同样适用。若清单中任何 feature 引用 `dep:json_lib`，则不再自动声明 `json_lib`，即使该 feature 本次没有启用。显式定义的同名 feature 只展开自身引用；例如 `json_lib = []` 不会自动启用依赖，`json_lib = ["dep:json_lib"]` 才会。`dep:` 是清单中引用依赖的语法，不是可直接传给 `--features` 的名称。目标条件和依赖域的限制仍然生效。

当启用的 feature 引用 `alias/feature` 时，解析器同时启用对应的可选依赖，合并该依赖声明中的 `features` 与转发的名称。例如 `fast = ["codec/simd"]` 会启用可选的 `codec` 并请求它的 `simd`，不必再写 `dep:codec`。这不改变 `default-features`、目标条件或依赖域；生效的依赖没有声明所请求的 feature 时，解析失败。

Feature 必须 additive：启用 feature 不能删除 API、禁用依赖或改变同一 API 的类型；互斥 feature 组合是 package 设计错误，resolver 不提供“最后一个获胜”。源码用 `#[cfg(feature = "name")]` 检查当前 package feature。

在不改变入口或公共接口的情况下增添可选代码的示例见[让默认 feature 控制一段代码](../guide/package-build.md#default-source-feature)。

根包使用 `--no-default-features` 或依赖声明 `default-features = false` 时，只关闭该包的默认 feature。即使启用的 feature 集为空，仍需解析当前域和目标上生效的所有非可选依赖，包括传递依赖。未启用的可选依赖不进入解析图。

同一 package ID 分三域统一 feature：目标普通依赖域、目标 test/bench/example 域、宿主 build.gg 域。每个域内对所有选择 target 取并集；三域之间不泄漏，不同目标名之间也不统一。feature 集与目标名进入编译缓存 key。

例如，同一目标的普通域中，`app` 通过 `left` 和 `right` 引入同一个本地 `shared`，两条边分别请求 `alpha` 和 `beta`。`shared` 只记录一份该域的结果，包含这两个 feature；两条入边仍分别记录自己的依赖别名和 feature 请求。

根包也使用解析得到的 feature 闭包。读取根包的锁图记录时，按规范包名、精确版本和本地 source 匹配，不会把其它归属者或其它目录的同名包当作根包。若 `default = ["bundle"]` 且 `bundle = ["cli"]`，则默认构建会选择要求 `cli` 的 target，源码中的 `cfg(feature = "cli")` 也生效。关闭自动默认 feature 后仍可用 `--features bundle` 或显式 `--features default` 启用它。混合选择 target 时，各 target 只读取本域结果。

已解析但为空的域仍使用空 feature 集；只有尚未取得对应域记录时（例如预选 target），才回退到命令行请求的 feature 集。

目标选择校验启用项是否已在当前包声明。改变已知 feature 的次序或重复传入同名项不会改变选中的目标；如果列表含有未声明的名称，在选择目标前报告传入列表中的第一个未知项。

## 锁文件

workspace 使用根目录的一个 `gugu.lock`。普通解析命令采用 Cargo 行为：锁不存在时创建；清单约束变化、选择 target/feature 需要新节点或锁中节点不再合法时，普通 build/check/test 可以自动更新。`--locked` 要求命令不得改变锁，`--offline` 禁止网络，`--frozen` 同时等价于 locked + offline。命令行参数、输出格式与退出码见[工具链与命令行](toolchain-cli.md)。

从全工作区切换到部分成员时，若所选解析结果与现有锁不完全相同，可以复用完整工作区锁，但必须同时满足：按当前清单、目标和 feature 重新解析整个工作区后仍与现有锁一致；所选包的身份、checksum、依赖边和各域 feature 均已被该锁覆盖。此时普通命令不会把锁缩成成员子图，`--locked` 和 `--frozen` 也不因少选了成员而失败。实际编译和查询仍只使用本次选择的解析结果。非只读模式下，显式 `gugu update -p` 仍按指定成员更新锁。若收窄解析根会改变锁图，只读更新必须拒绝。

含 bin、staticlib 或 cdylib 的应用 workspace 应把锁文件提交版本控制。只有普通 lib 的 workspace 可以不提交，但本地构建仍可生成锁；发布归档默认不包含锁。该规则是发布与协作约定，不改变 resolver 算法。

锁文件稳定记录：

- package ID、精确版本和 source；
- registry package 的 package checksum（见[发布与生态](publishing-ecosystem.md)）；
- Git commit 与规范 tree hash；
- 已解析的依赖边及其 normal/test/build 范围；
- target 条件；
- 三个 feature 统一域的结果；
- patch 后实际 source。

节点按 package ID 排序。同一节点的依赖边按域（normal、test、build）、alias、被依赖的 package ID 稳定排序；排序键相同时保留边的原有相对顺序。节点的三个 feature 域都要编码，缺失的域写为空列表，各域中的 feature 名称排序并去重。依赖边记录的 feature 请求不应用节点 feature 域的排序和去重规则。

锁不记录编译器版本、宿主绝对路径、workspace path 内容哈希、构建缓存位置或 strip 状态。Path source 写 workspace 相对规范路径；移出 workspace 的 path 写相对当前 package 的规范路径，不能写机器绝对路径。
从真实规范化路径生成 path source 时，实际写入锁文件的目标路径分量必须是 UTF-8。不可编码的分量须报告依赖解析错误，不能删除、替换或折叠成另一条路径；共有祖先及生成 `..` 所替代的宿主目录名不进入锁文本，因此这一限制不影响可以无损表示的相对路径。
锁图读取、编码与写入均校验节点和依赖边的 path source 文本：根与目标相同时使用单独的 `.`；其他情况用 `/` 分隔非空分量，可有连续的前导 `..`，之后为普通路径分量，也可以仅有前导 `..`。拒绝重复或末尾分隔符、内嵌 `.`、普通分量后的 `..`、绝对路径、盘符前缀、反斜杠和 NUL。合法文本原样保留；非法拼写不能作为另一种 package 身份，不改写成其它路径，也不查询宿主文件系统或替换已有锁文件。此规则只约束规范锁身份，不改变清单相对路径在解析后的规范化规则。

锁内容与清单、package checksum、Git tree 或 package 自身清单不一致时是解析错误。工具不能在 `--locked` 下悄悄改正。
锁图的读取与编码、写入都必须拒绝重复的完整 package ID（source、规范包名、精确版本三者相同），以及指向图中不存在的完整 package ID 的依赖边；仅包名和版本相同不足以满足不同 source 的边。结构校验失败不得替换已有锁文件，不能生成随后无法读取的锁图。
锁边的 `target` 条件在读取与写入锁图时均按清单的 `cfg(...)` 语法和允许的键校验；非法条件须报告所属 package、依赖别名与原因，不能等到从锁图恢复候选声明时才失败。合法条件文本保持原样；校验失败不替换现有锁文件。
解析在进入 target 源码的 frontend 前完成。source index 的候选返回顺序、workspace 成员顺序和并发完成顺序都不得影响结果；resolver 按 source/package/version 统一兼容约束，并在同一解析域合并 feature。缺少可验证候选、source identity 冲突、循环依赖、feature 引用缺失和锁图悬空边都必须在 frontend 前失败。`build`/`check` 产生的锁图必须使用规范字段排序编码；`--locked` 只允许读取并验证既有锁图，不能写回或自动修正。

## 单一编译流水线

Gugu 没有 dev/release/test/bench profile，没有自定义 profile，也没有 `--release`。优化取向只有 `speed`（默认，优先运行速度）和 `size`（优先代码体积）：命令行 `-O` / `-Os` 分别等价于 `--opt-level=speed` / `--opt-level=size`。同一次命令只能指定一次优化取向。

配置文件 `.gugu/config.toml` 的 `[build] opt-level = "speed" | "size"` 设置默认取向，沿用配置文件覆盖顺序，命令行优先。目标、依赖和 runtime/std 使用同一取向；宿主 `build.gg` 工具固定使用 `speed`，缓存身份与目标编译隔离。优化取向及策略版本进入编译缓存身份，不成为源码 cfg。编译器仍生成运行时所需源位置和行号信息；清单不能单独覆盖依赖的优化取向或 codegen 配置。

test 与 bench 是正交 target/harness 模式，不是 profile。实现还可以提供 race、coverage 等插桩，但它们不能成为源码 cfg 或改变用户 API。源码只能观察 `cfg(test)` 和 `cfg(bench)`；test/bench 与任何插桩选择都进入编译缓存 key。

`--strip` 是布尔参数，只对已经生成的最终 ELF/PE/静态库执行镜像后处理；它删除调试节、非导出符号和其它不可观察元数据，不触发重新解析、类型检查、单态化或 codegen。C 导出、展开信息、GC 栈图、源码位置节（`.gugu.src` / `.gugusrc`）、`std.src` 和 panic 位置等语言可观察或运行时必需数据不能删除。strip 前后共享同一编译缓存，只产生两个末端镜像 action。

后处理按目标文件格式选择，不依赖编译器所在宿主的架构。`x86_64-linux` 和 `aarch64-linux` 共用 ELF64 规则，`x86_64-windows` 使用 PE32+ 规则。当前不支持 Mach-O 的 `--strip`；需要写出这类产物时，两个 macOS 目标均报告不支持该格式，不会把未处理的镜像当作处理成功。

运行时整数语义不因构建命令改变：加、减、乘、整数负号、有符号左移和显式整数变窄都按目标位宽二进制补码环绕或截断。除零仍 panic；`MIN / -1` 结果为 `MIN`，余数为 0。负移位量 panic；非负移位量先按位宽取模。comptime 溢出仍是编译错误。

## 内建块物化与加载 {#builtin-materialization}

并发构建不得就地覆盖已发布的内建制品。每个目标和风味的独立文件应一次性替换：已打开的读者继续读到原有的完整快照，后来的读者只会读到某次完整发布。共享测试视图的更新不得改变另一构建已经生成的嵌入输入。

内建源码的解析结果与不依赖用户程序的单态化派生允许随内建块复用。复用必须保留完整源码宏展开、cfg 选择、泛型实参、调用依赖和确定性编号；源码位置重新绑定到当前编译会话，诊断、闭世界实例集合及最终产物必须与独立派生一致。用户声明、目标或内建内容变化不得误用其它输入的结果；用户泛型实例和跨越内建边界的依赖仍按本次程序求解。

`GUGURT01` artifact 的 `source manifest` 与接口摘要由 builder 写入，`prebuilt` 段由 façade 的 build script 调用 `gugu_frontend::materialize` 派生并写回；该入口依次组合基础表 `materialize_tables` 与函数表 `materialize_functions`。两阶段分别必须确定性复现，函数阶段输入是已验证且函数表为空的基础表，输出比较覆盖完整 artifact。物化只覆盖与用户无关的层：名称前缀、身份表、早期常量、类型检查结果、HIR 片段、GIR body、契约类型目录、模型层，以及可安装内建实例的分析摘要、poll 之后的 LIR body 与链接前的 x64/A64 机器片段。编号前缀按 `source manifest` 顺序固定，跨块引用只走稳定键，因此内建块下标的含义在用户编译里仍然成立。机器片段可以在可安装集合选定后按需派生，但入选集合、各层编码及验证规则必须与完整派生一致；避免计算最终不录制的片段不得改变 artifact 字节。冻结类型表的传递分类可以在同一分析 world 内共享；函数状态、调用摘要和预算仍按各实例独立求解。目标不可变 descriptor 及注入源码路径的规范化结果可复用，但不得改变目标摘要或 runtime 来源授权依据。

内建世界的参与范围由 import 闭包决定，闭包本身在构建期算好：物化表用 `floor_modules` 写出固定地板集（`std.prelude` 与 `std.runtime.core`/`std.runtime.platform`/`std.runtime.scheduler`，按点分模块路径严格升序），用 `contract_modules` 写出贡献 `ContractRecord` 的内建模块（当前取 `std.runtime.*` 全集：它是契约载体的超集，分块安装落地后再按 `linkage` 精确收敛）。加载期的 `gugu_frontend::closure_program_modules(imports, prebuilt)` 取「地板集 ∪ 契约集 ∪ 被用户 `use`/路径引用触达且出现在 `module_order` 里的模块」：地板集与契约集恒在内，用户拼写的非内建路径直接忽略。物化表校验要求这两个集合都是 `module_order` 内的严格升序子集，且地板集不能为空——地板集写空意味着 artifact 的生产方漏算了恒需模块，属于 invariant 失败而不是可退化状态。 物化表还按 `module_order` 逐模块记录定义与 owner 区间（`blocks`）：定义编号按「物化块优先、模块编号、模块内登记顺序」排列，`Definition.module` 因此单调不减，区间首尾相接即可覆盖整张表；安装端校验每块里的定义归属与该块声明的模块编号一致、两列区间长度合计等于表长。

用户编译只有一条加载路径：`BuiltinPrefix` 先核对容器 schema、各层 revision 与表内容摘要，再校验结构（定义编号稠密、稳定键唯一、位置落在内建前缀内），最后把持久位置按当前 `SourceMap` 重建为会话局部 `Span`，并按当前世界重算 owner 输入身份。物化模块占据文件 ID 与模块表前缀，未物化的内建源（探针源）与用户模块依次追加。缺失 `prebuilt`、revision 或摘要不符、结构校验失败都直接失败，**不存在源码回退路径**。

内建源码宏展开后的解析结果、生成源码与展开来源随 artifact 物化并校验摘要；安装时恢复完整结果，不重新求值宏脚本或解析生成片段。内建原始源码和生成源码共同占据文件前缀，宏展开记录在用户源码登记前恢复，因此用户文件数量、逻辑路径和配置不能改变内建生成项的源码身份。

文件表依次登记原始内建源码、内建生成源码、探针与用户原始源码、用户生成源码；用户宏的展开编号接续内建展开记录。判断生成源码归属时沿其宏调用来源追溯，不依赖文件名形式。

编号前缀不变式：内建块在 `names::DefId`、`HIR DefId`、`TypeId`、模块表与文件表里连续占位；降级按「内建块先完成签名、侧表与 body，用户定义整体追加」两段推进，否则用户入口诱导的类型会插进内建块中段。加载路径与强制现算路径必须给出完全相同的编号无关指纹与诊断集合，该等价性由 `numbering_stability` 用例以真实语料逐项锁定。

## 单一 build.gg

package 根存在 `build.gg` 时，它是唯一 build task。没有该文件且未显式声明 build 路径时，不存在 build task。build.gg 为宿主目标名编译，使用 `[build.dependencies]`，在任何 target 源码解析前执行；它必须提供：

```text
fn main() Result[(), string]
```

返回 `Err`、panic 或违反输出协议都会使 package 构建失败。build task 可以使用完整 Gugu、unsafe、FFI 和宿主标准库；权限门不是安全沙箱，低层代码可以绕过它。build task 的模块闭包只包含 `build.gg` 自身与 `[build.dependencies]` 提供的模块——package 其余源码不进入 build task 编译，`emit_module` 产生的 `generated.*` 模块也只注入 target 编译，不回流到 build task。build task 编译域定义 `cfg(build_task)` 为真，build.gg 可据此条件化只面向构建场景的代码路径；普通 target 编译不定义该 atom。

`std.build` 提供类型化构建接口，至少包括：

```text
struct RunOptions {
    cwd: string
    env: Vec[(string, string)]
    inherit_env: bool
}

struct ProcessOutput {
    code: int
    stdout: Vec[byte]
    stderr: Vec[byte]
}

fn out_dir() string
fn host() string
fn target() string
fn features() Vec[string]
fn rerun_if_changed(path_or_glob: string)
fn rerun_if_env_changed(name: string)
fn rerun_always()
fn emit_module(name: string, path: string)
fn define_cfg(name: string)
fn define_cfg_value(name: string, value: string)
fn link_library(kind: string, name: string, path: string)
fn link_search(path: string)
fn warning(message: string)
fn error(message: string) !
fn run(executable: string, args: &[string], options: RunOptions) ProcessOutput
```

构建信息通过这些类型化 API 传递，不解析 stdout 魔法指令。所有 `std.build` 调用共享一条按序追加的原生 action 记录：构建宿主在任务开始时写入 out_dir/host/target/features 头，每个 API 追加对应条目，宿主在任务结束时回收——因此 `std.build` 只能在 build task 上下文中调用，任务外调用（包括普通程序里的调用）一律 panic。`emit_module` 的文件必须位于 `out_dir()` 下，并以保留根 `generated.<name>` 加入当前 package；同名用户模块或重复 emit 是错误。`link_library` 的 kind 只能是 `"static"` 或 `"dynamic"`，最终仍由 Gugu 编译器写 ELF/PE，不调用系统链接器。`dynamic` 记录映射为纯装载依赖（ELF `DT_NEEDED`/PE 导入目录条目，不产生待解析符号）；`static` 需要归档搜索路径通道，本版本未接入，记录即构建错误。`link_search` 与 `link` 的 `path` 字段记录为元数据，链接器搜索路径在本版本未接入。`define_cfg*` 不能覆盖内置 cfg、feature 或另一不同值，并进入缓存 key。`run` 捕获 stdout/stderr，进程非零退出不会自动 panic，由 build.gg 根据 `code` 决定；无法启动进程则 panic。

`out_dir()` 返回宿主绝对路径，包括调用者使用相对 `--target-dir` 的情况。返回值可直接拼接 `/generated.gg` 后构造 Path 写入，再以同一字符串调用 `emit_module`。Windows 的扩展长度盘符路径和 UNC 路径在文件访问与生成记录回收时采用相同的分隔符规则，保留原绝对根；词法归一仍须拒绝越出 out_dir 的路径。

在 x86_64 Linux 上，回收 `link_library("dynamic", name, "")` 记录后，目标编译必须采用所选工具链的默认动态解释器，并为可达普通外调补齐线程桥接依赖；不要求构建记录提供解释器，也不要求程序使用 Resolver 或环境 API 来间接启用动态装载。首次执行与缓存复用同一记录时，这些链接语义一致。目标装载契约见[平台与 ABI 参考](platform-abi.md#executable-image-forms)。

build.gg 首次构建必定执行。执行期间调用 `rerun_if_changed` / `rerun_if_env_changed` 记录下一次重跑条件；任一匹配输入变化、build.gg/清单/build 依赖变化、宿主/目标/feature 变化或 `rerun_always` 都使任务失效。一次成功执行没有登记任何 rerun 条件时，默认 package 归档范围内任一文件变化都重跑，与 Cargo build.rs 一致。

普通文件读取、run、网络、时间或随机不会自动成为重跑条件；任务作者必须用 rerun API 声明能代表外部结果的文件/环境，或使用 `rerun_always()`。漏声明导致旧生成物被复用是 build task 的错误。未失效时直接复用记录的生成文件与构建元数据，不执行 build.gg，也不发生权限询问。

`run` 直接执行规范化 executable + argv，不经过 shell。调用记录 executable、argv、cwd 和显式环境供权限门显示，但不会自动追踪子进程读取的文件、网络或其后代进程。获准的进程及后代拥有当前用户的完整宿主权限。

build.gg 不能直接调用 `std.process.Command` 或 `ShellCommand`；外部进程只能通过 `std.build.run` 启动，使 executable、argv、cwd、环境、权限请求和重跑声明都进入同一 action 记录。需要 shell 时，build task 必须把 shell 本身作为 executable、把脚本作为显式 argv；不存在不透明的 build shell 捷径。

## 构建任务权限门

权限门默认关闭；关闭时 build.gg 的文件、环境、网络和进程操作全部放行，行为与普通本地程序相同。`--permission` 开启规则检查：

- `GUGU_PERM_{READ,WRITE,ENV,NET,RUN}` 与对应 `--*-allows` 命令行列表提供预授权规则；`--read-allows`、`--write-allows` 的无通配规则按目录前缀匹配（`/etc` 覆盖 `/etc/passwd`），其余按 `*` 单通配 glob 比较；文件读写的路径参数含 `..` 词法段时一律拒绝，不做归一化推断（`/work/out/../x` 不能借前缀授权逃逸）；
- 非交互环境（stdin 非 TTY，或 `GUGU_PERM_NONINTERACTIVE`）中没有匹配项立即失败；交互式询问与永久授权存储在本版本未实现，授权只能通过命令行或环境变量逐次给出；
- `-A` 显式允许全部操作；
- 拒绝表现为 build task 以带说明的 panic 退出，不记录 deny 状态，宿主将任务视为失败；
- 工具链自身对 record 文件与 out_dir 的写入不经权限门，out_dir 同时是 `emit_module` 等生成操作的授权输出区；记录中的 emit 路径经词法归一（折叠 `.`/`..`）后仍须落在 out_dir 内，越界或无前缀的记录直接判为构建错误；
- 权限门当前只在 Linux 宿主编译域生效：windows 目标中检查点为空操作，授权判定不生效；windows 宿主的 env 读取通道在本版本未实现。
- env 检查点覆盖 `std.env` 全量操作与 `rerun_if_env_changed` 声明读取；run 检查点在 `std.build.run` 与 `std.process` 的启动点；net 检查点覆盖 TCP connect、bind 与 UDP `send_to`/`connect` 的远端地址。
- 记录协议字段中的 TAB/CR/LF 统一清洗为空格，字段内容不能伪造额外记录行；`rerun-env` 记录只保存变量名，宿主在计算指纹时重新读取值，明文不落盘。
- 同一 package 的 build task 目录（record/inputs/out/lock）在并发构建间互斥：锁文件以 hard_link 原子创建并记录宿主与 build task 子进程 pid（不支持硬链接的文件系统退回 create_new 写入，子进程 pid 同样原子写入），全部退出或进入僵尸态才视为残留锁，由原子 rename 认领回收而非直接删除；无法读出 pid 的锁文件超过数秒窗口同样按残留处理；持有者在运行时后到的进程等待锁释放，超时即报错，不会混读另一进程的产物；指纹文件只在任务成功后才写出，失败留下的半截记录不会被后续构建复用。

`--run-allows` 同时匹配规范化 executable 路径 glob 与 argv 各位置的 glob；规则缺少 argv 部分时只授权 executable，不限制参数。Windows 路径比较使用规范大小写与分隔符，Unix 按字节区分大小写。

该机制完全是 advisory 规则检查，不是 OS sandbox：build.gg 可以通过 unsafe、FFI、直接 syscall、已获准进程或修改工具状态绕过；`-A` 也允许写任意宿主位置，包括缓存。工具必须在界面和文档中明确这一点，不能把 `--permission` 描述为执行不可信依赖的安全边界。

授权与否不进入编译缓存 key；它只决定本次需要执行 build.gg 时某个操作能否发生。

## 缓存与 Target 视图 {#cache-and-target-view}

工具规范两个全局缓存，内部目录布局不是稳定 API：

1. **依赖源码缓存**：保存 registry 元数据、不可变归档、解包源码、Git commit/tree 与校验信息。多个 workspace 和并发进程共享。
2. **编译 action cache**：保存可复用的解析、类型检查、生成物、目标代码或完整镜像 action。规范不规定内部按模块、package、单态化还是镜像分层。

编译 action key 必须完整覆盖会改变输出的输入：编译器构建身份、宿主与目标名、target 种类、test/bench/插桩模式、feature 域、完整锁图、所有可达源码与 `embed_file`、源码宏展开闭包与生成文本、宏预算属性、comptime capability registry、冻结 type universe 与被消费的 late 常量、跨 package 公共分析摘要对象键、build.gg 记录输入和输出内容、cfg、native 链接元数据。公共分析摘要的生产 action 必须因实现输入变化而重算；若重算后的可消费摘要相同，其内容对象键保持不变，依赖 action 不继续失效。绝对 workspace 路径若不影响可观察输出不得进入 key；`std.src.file` 使用 package 相对规范路径以允许跨目录命中。
无序的输入集合与映射使用固定的规范顺序；收集或插入条目的先后不改变同一组输入的 action key。

Linux 默认使用 `$XDG_CACHE_HOME/gugu`（未设置时 `~/.cache/gugu`）、`$XDG_CONFIG_HOME/gugu`、`$XDG_DATA_HOME/gugu`；Windows 使用对应 LocalAppData/RoamingAppData/Known Folder。`GUGU_CACHE_DIR`、`GUGU_CONFIG_DIR`、`GUGU_DATA_DIR` 可以覆盖。首版只规范本地缓存，不定义远程缓存协议。

依赖源码与归档默认不会自动淘汰，只由显式 cache clean/gc 删除，以保证离线可用。编译 action cache 使用可配置容量和最近使用 LRU 自动回收。容量默认 512 MiB，由环境变量 `GUGU_ACTION_CACHE_MAX_MB` 的无符号 64 位整数 MiB 值覆盖；缺失或无法解析为该整数时使用默认值，显式 0 是零容量。合法 MiB 值转换为字节时若超过无符号 64 位范围，容量饱和到最大值，不得环绕或 panic。实现必须保证正在读取或写入的 entry 不被回收。并发写以临时文件、内容哈希验证和原子发布完成；损坏或摘要不符的 entry 必须隔离并重新构建。
持久 action record 的存储键必须是单一非空规范相对路径分量；所有宿主统一拒绝 `.`、`..`、斜杠、反斜杠、NUL 和 ASCII Windows 盘符前缀，不将非法拼写规范化为另一条记录。读取与发布在访问对应目录前执行该词法检查，无效键是缓存结构错误，不是缓存未命中；无效发布不创建临时目录、不写入或替换记录。合法存储键原样使用，宿主文件系统自身的命名规则仍然适用。

持久 action record 原子替换期间，暂存的新记录与移出条目目录的旧回滚备份都属于尚未发布的数据，不参加已发布条目的枚举、完整性校验、容量统计、LRU 回收或 cache clean。此时读取原键可以暂时未命中；新记录重命名失败时，旧备份保留给发布操作尝试恢复。

持久 action record 的读取与 `gugu cache verify` 使用一致的完整性检查：记录内的存储键必须对应实际 entry，payload 长度与内容摘要均须与元数据一致。即使内容摘要匹配，存储键或长度不一致仍属于损坏；读取失败不返回 payload、不刷新最近使用时间，`verify` 将该 entry 隔离。
实现使用以下稳定输入边界：registry archive 先解包为规范相对文件集合，再以 `gugu-package-v1`、路径长度、路径字节、内容长度和内容字节组成内容流计算 SHA-256；缓存条目另外保存每个文件的长度与 BLAKE3 摘要。缓存布局为 `dependencies/v1/packages/<package-key>/record.toml` 与 `files/`，`tmp/` 只放未发布临时目录，损坏条目移入 `quarantine/`。
从缓存、path 或 vendor 的物理目录读取 package 时，先将宿主目录分隔符转换为 `/`，再校验规范相对路径；相同文件集合在各宿主上具有相同逻辑路径与 checksum。archive 和缓存记录中的逻辑路径必须直接满足规范，不转换其反斜杠；Unix 文件名中的字面反斜杠也必须拒绝。
文件逻辑路径的每一段都必须非空，且不能是 `.` 或 `..`；包括中间的 `.`、末尾的 `/.` 与末尾分隔符，不能先让宿主路径解析器消除这些写法再接受。这样不同逻辑路径不会因这些别名在缓存或 vendor 中落到同一个文件。
package 文件集合、archive 和缓存记录在所有宿主上统一拒绝 ASCII 盘符前缀；`C:lib.gg` 与 `C:/lib.gg` 都不是合法的包内逻辑路径。Unix 目录中的同形文件名也不能进入 package，不能因为当前宿主将它视作普通相对文件名就接受。

从宿主文件系统获得的源码与自动发现的 target 物理路径，以及物化产物的宿主路径，接受宿主原生目录分隔符：Windows 的 `src\main.gg` 与 `src/main.gg` 表示同一路径，源码逻辑路径统一为 `/`。清单中显式 target 的 `path` 仍必须使用 `/`，不会转换其中的反斜杠。分隔符转换不放宽边界检查：绝对路径、越过 package 根的源码路径，以及含 `..` 分量的 target 入口和产物路径仍须拒绝。

`TargetView` 的 target 目录名及产物相对路径也在所有宿主统一拒绝 ASCII Windows 盘符前缀，例如 `C:debug`、`c:/bin/app` 或 `Z:`，即使待物化的产物集合为空。非盘符前缀的普通路径文字不因含冒号而被此词法检查拒绝；宿主文件系统自身的命名规则仍然适用。

vendor 根包含严格的 `.gugu-vendor.toml` 映射；每个 registry/Git package 使用由 package identity 派生的 `pkg-<key>` 目录，并记录 source、锁定 registry checksum 和内容摘要。读取 vendor 时 package 集合、目录集合、source、每个文件和整体摘要都必须与锁图一致，path package 仍从本地目录读取。输入准备在 codegen 前完成，cache 与 vendor 不会静默互相回退。

实现中的 `ActionInputs` 按规范固定编码全部影响输出的输入，集合/映射按编码键排序，使用 `gugu-action-v1` BLAKE3 派生 `ActionKey`；其中必须包含 target descriptor、embedded runtime artifact manifest、runtime contract/analysis/codegen/encoder revision、compression/routing/provenance/combining policy 与 feature set。缓存命中只改变输入来源，不改变 key 或依赖输入字节。`TargetView` 物化到 workspace target 视图，并拒绝绝对路径与目录穿越。写入前校验整个产物集合，拒绝重复路径及一个文件产物同时是另一个产物的祖先目录的冲突；无效集合不写入或替换任何产物。合法集合按调用方给出的顺序逐个原子写入文件，不承诺发生 I/O 错误时回滚整个集合。

同一次 target 物化不接受相同的产物相对路径。检测到重复路径时，在写入任何本次产物之前拒绝请求，保留已有文件；成功时按提交的产物顺序返回其落盘路径。

命令行的 `gugu cache dir` 返回 action 缓存目录。`gugu cache verify` 的检查数表示这里校验的条目数，不是编译器在本次构建中执行的内部查询数。

内建 runtime/std 只允许在 compiler build-time 生成并嵌入 target 专属 `GUGURT01` artifact；用户编译不重新读取内建源，也不提供 artifact 缺失时的源码 fallback。artifact 的 magic/schema/length/digest/target/source manifest 或 revision 校验失败必须报告 compiler/backend invariant，不能产出镜像。

workspace `target/` 只呈现用户产物、build.gg 生成物和可读日志，不是唯一缓存来源：

```text
target/
├── <target>/
│   ├── bin/
│   ├── lib/
│   ├── tests/
│   ├── benches/
│   └── examples/
├── package/
├── doc/
├── generated/
└── build-logs/
```

工具可以用硬链接、reflink 或复制从全局缓存物化 target 视图，行为不可观察。`GUGU_TARGET_DIR` 或命令行可以覆盖 workspace target 目录。`gugu clean` 默认只清当前 workspace target；显式 cache 子命令清全局依赖或编译缓存。

## Registry、校验与镜像

Registry 依赖使用稀疏 HTTPS 索引；每条版本记录至少提供 owner/name、SemVer、yanked 状态、package checksum、依赖要求、feature 和发布元数据。registry source identity 是 package ID 的一部分，不同 registry 的同名同版本 package 不能合并。协议版本、索引记录字段、发布 API、不可变归档和可选签名见[发布与生态](publishing-ecosystem.md)。

锁文件记录精确 registry source、版本和 package checksum。工具在解包、缓存命中、编译输入和 vendor 物化前验证 checksum；记录不符时隔离损坏 entry，`--offline` 下直接失败。首版不依赖公共 checksum transparency database。

依赖源可以配置默认 registry、alternate registry、镜像与私有 registry。镜像只替换同一 source 的网络位置，不能改变 source identity、版本、yanked 状态、签名或 checksum。配置、allowlist、认证和重定向规则见[发布与生态](publishing-ecosystem.md)。

Git source 规范化 URL，锁定 commit 与 tree hash。发布 package 的 Git 依赖必须指定不可变 `rev`；私有 Git 认证由用户环境或凭据配置提供，不能写入锁文件、package 归档或可导出的构建缓存元数据。

## Vendor 与离线

`gugu vendor` 严格从当前锁图生成 workspace `vendor/`，复制实际选中的 registry/Git package，并写校验元数据和 source 映射。vendor 树默认只读，不包含 path package、其它 package 的 vendor、VCS 元数据或构建缓存。

存在 `vendor/` 不会自动改变解析。只有 `--vendor` 或 workspace 本地配置显式启用时才从 vendor 读取；vendor 节点、checksum、清单或锁图不一致时失败，不回退网络。`--offline` 禁止 registry、镜像、Git 和其它工具链网络访问，只允许已校验全局缓存或显式 vendor；完整模式组合和 `std.build` 网络边界见[发布与生态](publishing-ecosystem.md)。

`--frozen` 等价于同时启用 `--locked` 与 `--offline`，但不自动启用 vendor。

## 打包与发布

`gugu package` 生成发布归档、文件清单和 package checksum；默认排除 target、vendor、VCS 数据、`gugu.lock`、临时文件、未声明生成物和凭据。归档清单、路径安全、规范内容流和 checksum 算法见[发布与生态](publishing-ecosystem.md)。

`gugu publish` 在隔离归档视图中重新验证清单、target、依赖 source、Git rev、feature、build 输入和文档，然后向 registry API 上传不可覆盖的 package。`gugu yank` 只改变 registry 的 yanked 状态，不删除归档或改变 checksum；已有有效锁图仍可使用被 yank 版本。发布、签名和撤回的完整 HTTP 契约见[发布与生态](publishing-ecosystem.md)。

## 错误与确定性

下列情况必须在构建目标代码前失败：清单 TOML 错误、未知核心字段、workspace 成员冲突、target 重名、依赖循环、SemVer 无解、锁不一致、checksum 不符、缺少 feature、build.gg 失败、权限门拒绝、vendor 不完整、offline 缺包、发布归档不自足。

同一编译器身份、相同 target/插桩/feature、相同锁图、相同规范源码和相同 build 输出必须产生语义等价产物。Registry 返回顺序、workspace glob 枚举顺序、缓存是否命中、target 物化方法、权限授权存储顺序和本机绝对路径不能改变解析图或程序语义。

缓存是否命中也不能改变合法程序的接受结果或语义错误的诊断。
