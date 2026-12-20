# 包与构建

本章讲清单、依赖、workspace 与 `build.gg` 的日常用法；权威模型在[包、依赖与构建模型](../spec/packages-builds.md)与[发布与生态](../spec/publishing-ecosystem.md)。

## 清单

`gugu.toml` 描述包的名称、target、依赖与 feature。一个 package 至少一个 lib 或 bin target；`src/main.gg` 是 bin 入口、`src/lib.gg` 是 lib 入口。

## 依赖

假设相邻目录 `../core` 是名为 `core` 的包，声明了 `simd` 这个 feature。只想启用 `simd`，不需要它的默认 feature 时，在当前包目录执行：

```text
gugu add core --path ../core --features simd --no-default-features
gugu update
gugu tree --depth 1
```

第一条命令把 `path`、`features = ["simd"]` 和 `default-features = false` 写入 `gugu.toml` 中的 `core` 依赖项。第二条命令按清单更新锁文件，第三条命令只显示当前包和它的直接依赖。`core` 是本地依赖，不会因此单独列为一棵树。要启用多个 feature，用逗号分隔，例如 `--features simd,yaml`。

要限制本地包的版本，把第一条命令中的 `core` 换成 `core@1.0`。`--path` 决定去哪里找包，`@1.0` 决定接受哪些版本。如果 `../core` 现在是 `2.0.0`，`gugu update` 会报告版本不匹配。

registry 依赖用 `owner/name` 指定包名。以下命令分别演示添加、指定版本和移除依赖：

```text
gugu add owner/name@1.2                   # 写入版本约束
gugu update -p owner/name --precise 1.2.3 # 锁定满足约束的指定版本
gugu remove owner/name                    # 从清单移除依赖
gugu update                               # 按当前清单刷新锁文件
```

`add` 的 `@1.2` 和 `@1.2.3` 都表示版本范围。比如 `core@1.2.3` 允许升级到 `1.8.0`，但不接受 `2.0.0`。要在清单里固定版本，用 `gugu add core@=1.2.3 --path ../core`。如果只想在清单允许的范围内指定 registry 依赖的锁定版本，使用上面的 `update --precise`，后面要写完整版本号，不能只写 `1.2`。

同一依赖也用于测试时，`gugu remove owner/name --dev` 只移除测试依赖，普通依赖不受影响。只移除普通依赖用 `--normal`，只移除构建依赖用 `--build`。不加这些选项时，三个表中的同名条目都会被移除。

只在测试里用到的本地库，可以用 `gugu add --dev` 写入 `[test-dependencies]`。完整示例见[让辅助库只用于测试](testing.md#test-only-dependency)。

解析产物写 `gugu.lock`；`--locked` 要求锁文件已最新、`--frozen` 等价 `--locked --offline`、`--offline` 只用本地缓存与 vendor。CI 上建议 `gugu build --frozen`。

## 按目标选择本地依赖 {#target-local-dependencies}

同一个包可以为 Linux 与 Windows 使用不同的库。先在空目录新建三个相邻的练习包，不需要 registry：

```text
gugu new --offline --lib labels-linux
gugu new --offline --lib labels-windows
gugu new --offline --bin label-cli
cd label-cli
```

在 `label-cli/gugu.toml` 末尾添加：

```toml
[target.'cfg(target_os = "linux")'.dependencies]
linux_labels = { package = "labels-linux", path = "../labels-linux" }

[target.'cfg(target_os = "windows")'.dependencies]
windows_labels = { package = "labels-windows", path = "../labels-windows" }
```

左侧的 `linux_labels`、`windows_labels` 是源码中的依赖别名，`package` 写库的实际包名。两个 `path` 都从 `label-cli/gugu.toml` 所在目录算起。清单条件使用 `target_os`；在源码中对应的写法是 `#[cfg(os = "linux")]` 或 `#[cfg(os = "windows")]`，键名不是同一个。

在 `label-cli` 目录执行：

```text
gugu tree --offline --target x86_64-linux --depth 1
gugu tree --offline --target x86_64-windows --depth 1
gugu check --offline --target x86_64-linux
gugu check --offline --target x86_64-windows
```

两棵树的根都是 `label-cli`。第一棵只显示子项 `labels-linux`，第二棵只显示 `labels-windows`，跟运行命令的电脑是哪种系统无关。两条 `check` 也分别检查指定目标，不会执行程序。以后在源码里使用这些库时，把各自的 `use` 和依赖它的声明放在对应的源码 `cfg` 下；否则另一个目标没有这条依赖，不能无条件导入。

这个练习的两个目标会得到不同的锁图。普通 `--offline` 禁用网络，但允许按本次目标更新 `gugu.lock`。使用 `--frozen` 时，先确认已有锁覆盖本次目标，不能仅凭锁文件存在就跨目标沿用。完整条件规则见[依赖声明与别名](../spec/packages-builds.md#dependency-declarations)。

## 离线检查和更新锁文件 {#refresh-lock-offline}

用两个本地包试一遍，不需要 registry。先在一个空目录创建工作区和初始的 `gugu.lock`：

```text
gugu new --workspace lock-demo
cd lock-demo
gugu new --lib core
gugu new --bin app
gugu add -p app core --path ../core --offline
gugu tree --workspace --offline --depth 1
```

此时 `app` 的直接依赖是 `core@0.0.0`。如果在最后一步生成锁之前运行 `gugu tree --workspace --frozen --depth 1`，命令会报告锁文件不存在，也不会替你创建它。

把 `core/gugu.toml` 里的版本从 `0.0.0` 改为 `0.0.1`，但先别更新锁文件。在工作区根运行：

```text
gugu tree --workspace --frozen --depth 1
```

命令返回非零，提示 `--locked 要求 gugu.lock 与当前清单、目标和 feature 一致`。旧锁文件不会被改写。要接受清单变化，先刷新锁，再用冻结模式核对：

```text
gugu update --offline
gugu tree --workspace --frozen --depth 1
gugu check -p app --frozen
```

现在树中显示 `core@0.0.1`，两个冻结检查都不会改写更新后的锁。用 `--offline` 更新时，所需依赖必须在本地可用；它和冻结检查不同，允许重算并写回锁文件。实际项目里核对并一起提交清单与锁的变更，CI 再用 `--frozen` 验证，不要在 CI 里顺手更新。

## registry 依赖的获取

依赖从配置的 registry 解析：索引取元数据、归档入库到全局缓存、锁文件记录 checksum 与签名。`gugu vendor` 把依赖物化到 workspace `vendor/`，配合 `--vendor` 离线构建。发布侧见[发布与生态](../spec/publishing-ecosystem.md)。

## workspace

工作区根可以只管理成员，不必自己也是一个包。下面创建工作区 `123-team`，让其中的可执行包 `app` 依赖库包 `core`：

```text
gugu new --workspace 123-team
cd 123-team
gugu new --lib core
gugu new --bin app
gugu add -p app core --path ../core
gugu tree --workspace --depth 1
```

`--workspace` 只创建工作区根，不能同时加 `--lib` 或 `--bin`。`-p app` 让 `add` 修改 `app/gugu.toml`，所以 `../core` 从 `app` 目录算起。最后一条命令会把两个成员都列为根，并在 `app` 下显示 `core`。

现在可以试试调用库里的函数。`core/src/lib.gg` 已经提供了公开的 `answer` 函数。打开 `app/src/main.gg`，在文件开头分两行写 `//! 使用本地库。` 和 `use std.io`，在 `main` 的花括号里写 `io.println(core.answer())`。在工作区根运行 `gugu check -p app` 检查调用，运行 `gugu run -p app` 会打印 `42`。

运行 `gugu doc -p core --no-deps`，打开 `target/doc/index.html`，依次点 `core` 和 `lib` 查看 `answer` 的签名和说明。点函数旁的 `[source]` 可以跳到声明所在行。想回到 API 页，点源码页顶部的 `lib`；点 `core` 再点“所有包”则回到文档总览。

运行 `gugu doc -p app` 时，`app` 仍能调用 `core`，但总览不会自动列出未选中的工作区成员 `core`。想同时浏览两个成员的文档，用 `gugu doc --workspace`。额外生成的 `deps/` 页面只属于工作区成员之外的依赖。

同一个库在不同平台公开的接口不同时，可以[按目标生成 API 文档](deployment.md#target-api-docs)并保留不同的输出目录。

`gugu.toml` 用 `members`/`exclude` 声明 workspace；`-p owner/name` 选单包、`--workspace` 选全部。收集式命令（`test`/`bench`/`--all-targets`/`--lib`）跳过没有对应 target 的成员。

新建工作区把根目录下的普通子目录当作成员，默认排除 `target`、`vendor` 和以点开头的目录。如果旧工作区在初始化 Git 后提示 `.git` 不是合法成员，可在根清单的 `[workspace]` 下把 `".*"` 加到 `exclude`。自定义输出目录也要排除，例如用 `--target-dir out` 时可以写 `exclude = ["target", "vendor", ".*", "out"]`。

多个包共享同一个 owner、版本或许可证时，可以在根清单中集中维护：

```toml
[workspace.package]
owner = "acme"
version = "1.2.3"
license = "MIT"
```

在想要继承的成员清单 `[package]` 下，把原有的版本行替换为 `version.workspace = true`，再写 `owner.workspace = true` 和 `license.workspace = true`。没选择继承的字段不会被自动填入。运行 `gugu tree --workspace` 可以核对包名和版本；打包时，归档内的清单会写入实际值。包名和 `publish` 开关仍由各包自己声明。

想看工作区中的 `app` 直接依赖了谁，运行 `gugu tree -p app --depth 1`。反过来，想看整个工作区中谁直接依赖 `core`，运行 `gugu tree --workspace --invert core --depth 1`。只想检查是否同时引入了多个版本时，运行 `gugu tree --workspace --duplicates --depth 0`。 完整练习见[追查两个版本分别从哪里引入](#trace-duplicate-versions)。

先运行 `gugu tree --workspace` 生成全工作区锁后，可以用 `gugu check -p app --locked` 只检查 `app`。只要全量锁仍与工作区一致，并覆盖本次检查所需的依赖和 feature，就无需为单个成员重写锁文件。

工作区根如果也是一个包，`gugu package -p <根包名> --list` 只预览根包本身，不会把子包一起装进去。实际打包时，归档里的 `gugu.toml` 不再要求工作区成员目录存在；从 `workspace.dependencies` 继承的依赖会写成独立条目。源清单保持不变。

如果包的说明文件不在默认位置，在 `[package]` 中设置 `readme = "docs/说明.md"`。即使只用 `include = ["src/**"]`，`gugu package --list` 仍应列出这份说明，但不会因此把 `docs/` 下的草稿一起收进来。

### 从工作区根默认选择哪些包 {#workspace-defaults}

如果平时从 `123-team` 根目录只想选 `app`，在根 `gugu.toml` 已有的 `[workspace]` 表中加一行：

```toml
default-members = ["app"]
```

这里写成员目录名，不是 `-p` 所用的包名。这个设置不会把 `core` 移出工作区，也不会阻止 `app` 使用它。

在工作区根用下面的命令核对选择范围，不需要编译项目：

```text
gugu tree --depth 0              # app
gugu tree --workspace --depth 0  # app、core
gugu tree -p core --depth 0      # core
```

`--depth 0` 只显示顶层包。在根运行 `gugu tree --depth 1`，仍会在 `app` 下看到直接依赖 `core`。在 `core/` 里执行 `gugu tree --depth 0` 则只显示 `core`：从成员目录启动时，默认选当前成员，不使用根的 `default-members`。

如果没有设置 `default-members`，从根启动时，像 `123-team` 这样只管理成员的工作区默认选全部成员；如果根清单也有 `[package]`，默认只选根包。显式传 `-p` 或 `--workspace` 会覆盖默认选择，后者也会选入根包。

## 追查两个版本分别从哪里引入 {#trace-duplicate-versions}

下面用两个本地版本和一个工作区复现，不需要 registry，也不编译程序。从一个空目录执行：

```text
gugu new --lib codec-v1
gugu new --lib codec-v2
gugu new --workspace tree-demo
cd tree-demo
gugu new --lib left
gugu new --lib right
```

在 `../codec-v1/gugu.toml` 与 `../codec-v2/gugu.toml` 的 `[package]` 中，都把包名设为 `name = "codec"`，加入 `owner = "demo"`，版本分别设为 `1.0.0` 和 `2.0.0`。两个目录都在工作区外。给 `left/gugu.toml` 加入：

```toml
[dependencies]
legacy_codec = { package = "demo/codec", version = "1", path = "../../codec-v1" }
```

给 `right/gugu.toml` 加入：

```toml
[dependencies]
new_codec = { package = "demo/codec", version = "2", path = "../../codec-v2" }
```

每个 `path` 都从引用它的成员目录计算，不是从工作区根算。从 `tree-demo` 运行：

```text
gugu tree --offline --workspace --duplicates --depth 0
gugu tree --frozen --workspace --duplicates --invert demo/codec --depth 1
```

第一条生成锁，只列出两个版本。第二条沿用锁，在每个版本下列出直接引入它的成员：

```text
└── demo/codec@1.0.0 (path+../codec-v1)
    └── left@0.0.0 (path+left)
└── demo/codec@2.0.0 (path+../codec-v2)
    └── right@0.0.0 (path+right)
```

`--invert` 用锁图中的包名 `demo/codec`，而不是成员清单中的 `legacy_codec` 或 `new_codec`。去掉 `--depth 1` 可以继续向上看间接引入者。查到重复版本本身不是命令错误；在脚本中用 `--format json` 读取 `package-tree` 的 `payload.roots`，不要只看退出码。

在这个练习中，可以把 `left` 的依赖改为 `version = "2"`、`path = "../../codec-v2"`，保留已有别名。重新解析并检查：

```text
gugu tree --offline --workspace --duplicates --format json
```

现在 `payload.roots` 是空数组：两个成员共享同一个版本。实际项目先确认两个使用方都兼容目标版本，再统一依赖。

## 在工作区共享依赖声明 {#workspace-shared-dependency}

多个成员使用同一个库时，可以把依赖来源写在工作区根，再让需要它的成员分别引用。先从空目录新建一个练习工作区：

```text
gugu new --workspace shared-deps
cd shared-deps
gugu new --lib messages
gugu new --bin client
gugu new --bin reporter
```

在根目录的 `gugu.toml` 末尾添加：

```toml
[workspace.dependencies]
messages = { path = "../messages" }
```

然后在 `client/gugu.toml` 和 `reporter/gugu.toml` 的末尾各添加：

```toml
[dependencies]
messages = { workspace = true }
```

这个条目虽然写在根清单中，继承后的相对 `path` 仍从使用它的成员目录算。`client/`、`reporter/` 和 `messages/` 都在同一层，所以用 `../messages`，两个成员就会引用同一个库。仅在根声明不会给成员自动加依赖；每个使用者都要写 `workspace = true`。练习里的来源都是本地路径，不需要 registry。

从工作区根运行：

```text
gugu tree --workspace --offline --depth 1
gugu tree -p client --frozen --depth 1
gugu tree -p reporter --frozen --depth 1
gugu check --workspace --frozen
```

第一条命令显示 `client` 和 `reporter` 各自依赖 `messages`，并写入工作区根的 `gugu.lock`。后两次看树各自只选择一个成员，仍使用这份锁；最后一条命令也沿用它检查全部成员。三条 `--frozen` 命令都保持离线且不改写锁文件。

如果某个成员需要不同的依赖来源，就在该成员内写完整依赖条目，不要在 `workspace = true` 旁再填一个 `path`。

## 添加并运行一个示例 {#package-examples}

`core` 是库包，不必添加 `src/main.gg` 也可以附带单独运行的示例。沿用上面的 `123-team`，在 `core/examples/quick.gg` 写入：

```gugu
//! 一个可以单独运行的包示例。
use std.io

fn main() {
    io.println(2 + 3 + 5)
}
```

<!-- docs-example: output -->
```text
10
```

这个文件会自动发现为名为 `quick` 的 example target，不必修改 `gugu.toml`。从工作区根运行：

```text
gugu check -p core --example quick
gugu run -q -p core --example quick
gugu build -p core --example quick
```

第一条只检查示例，不生成可执行文件。第二条会运行它并打印 `10`，`-q` 隐藏构建过程。第三条只构建不运行，示例产物位于 `target/<目标>/examples/`。

`gugu build -p core` 不会构建示例；要把示例也纳入检查，可用 `gugu check -p core --all-targets`。`gugu run -p core` 仍会找 bin，而 `core` 没有 bin，因此必须显式写 `--example quick` 来运行该示例。

## 给附带工具设置 feature 开关 {#feature-gated-bin}

如果一个包平时只需要默认程序，但还附带一个偶尔才运行的工具，可以用 `required-features` 让工具按需构建。先在现有工作区之外创建独立的包：

```text
gugu new --bin preview-demo
cd preview-demo
```

给 `src/main.gg` 顶部加上一行 `//! 默认入口。`，保留已有的 `main`。在 `gugu.toml` 的 `[package]` 表中加入 `default-run = "preview-demo"`，再在清单末尾追加：

```toml
[features]
preview-tool = []

[[bin]]
name = "preview"
path = "tools/preview.gg"
required-features = ["preview-tool"]
```

创建 `tools` 目录，把下面的程序保存为 `tools/preview.gg`：

```gugu
//! 只有预览功能启用时才构建这个工具。
use std.io

fn main() {
    io.println("预览: ", 42)
}
```

<!-- docs-example: output -->
```text
预览: 42
```

`gugu run -q` 仍运行普通入口。直接执行 `gugu run -q --bin preview` 会报告缺少 `preview-tool`，退出码为 `2`。启用它再运行：

```text
gugu run -q --bin preview --features preview-tool
```

这时会打印 `预览: 42`。`--bin preview` 选的是目标，`--features preview-tool` 开的是功能；只加 feature 而不选 bin，`default-run` 仍指向普通入口。

`gugu build --all-targets` 也不会自动启用 feature，仍跳过 `preview`。要让构建包含这个工具，运行 `gugu build --all-targets --features preview-tool`。这里指定所需的单个 feature 就够了，不必用 `--all-features` 打开所有功能。

## 让默认 feature 控制一段代码 {#default-source-feature}

如果只想控制同一个程序中的明细输出，不必新建另一个 bin。先在工作区之外创建独立的包：

```text
gugu new --bin feature-report
cd feature-report
```

在 `gugu.toml` 末尾加入下面的表。`default` 默认启用 `details`，而 `details = []` 表示它不再启用其它 feature。

```toml
[features]
default = ["details"]
details = []
```

用下面的代码替换 `src/main.gg`：

```gugu
//! 生成合计，并在启用明细时报告条目数。
use std.io

fn main() {
    let values = [7, 14, 21]
    let total = 0
    for value in values {
        total += value
    }
    #[cfg(feature = "details")]
    io.println("明细项数: ", values.len())
    io.println("合计: ", total)
}
```

没有启用 `details` 时，只打印合计：

<!-- docs-example: output -->
```text
合计: 42
```

在包目录依次运行：

```text
gugu run -q --offline
gugu run -q --offline --no-default-features
gugu run -q --offline --no-default-features --features details
```

第二条命令关闭自动启用的默认 feature，只打印上面的合计。第一条按默认配置运行，第三条只显式启用 `details`，两条都打印：

```text
明细项数: 3
合计: 42
```

三条命令都运行同一个 bin。`#[cfg(feature = "details")]` 在编译时决定是否保留它标记的语句，不是运行时开关。若要让程序每次启动时自行决定是否展示明细，用[程序实参](getting-started.md#program-arguments)。

## 按需启用依赖

沿用上面的 `123-team`，在工作区根给 `app` 加一个可选的库：

```text
gugu new --lib codec
gugu add -p app codec --path ../codec --optional
gugu tree -p app --depth 1
gugu tree -p app --depth 1 --features codec
```

第一次只会看到 `app → core`。第二次还会看到 `app → codec`，因为可选依赖自动提供了同名 feature。这里用 `-p app`，而不用 `--workspace`，是为了只看 `app` 引入了谁。`codec` 本身也是工作区成员。

如果想让 `app` 的用户只选择功能，不必知道依赖名，在 `codec/gugu.toml` 末尾加上：

```toml
[features]
simd = []
```

再在 `app/gugu.toml` 末尾加上：

```toml
[features]
fast = ["codec/simd"]
manual = ["dep:codec"]
```

```text
gugu tree -p app --depth 1 --features fast
gugu check -p app --features fast --frozen
gugu tree -p app --depth 1 --features manual
```

`fast` 同时启用 `codec` 和它的 `simd`。第一条命令更新锁文件，第二条用相同的 feature 离线检查，不改写锁。换成 `manual` 后，依然有 `codec`，但不再请求 `simd`。对比两次 `tree` 后 `gugu.lock` 中 `codec` 的 `features.normal` 就能看出差别。

只要清单里出现了 `dep:codec`，隐式的 `codec` 名称就不再可用。此时再传 `--features codec` 会报错，应改用 `--features fast` 或 `--features manual`。完整规则见[包、依赖与构建模型](../spec/packages-builds.md)。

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

在脚本里用 `gugu cache verify --format json` 查看检查数量 `checked` 和隔离数量 `quarantined`。发现损坏条目时退出码为 `1`，统计仍会输出。用 `gugu cache gc --format json` 可以查看实际回收的字节数 `freed_bytes`。

- 只想重新生成项目产物：`gugu clean` 删除构建目录，保留缓存。默认目录是工作区的 `target/`；如果用过 `--target-dir`、`GUGU_TARGET_DIR` 或配置覆盖，可以先用相同路径设置运行 `gugu clean --dry-run`。它只列出实际选中的目录及其是否存在，不删除文件。
- 只想清理缓存：`gugu clean --cache`（也可用 `gugu cache clean`）清理编译缓存，`gugu clean --registry` 清理 registry 下载的依赖。两种选项可以一起使用，此时保留构建目录。

`gugu clean --all` 还会删除构建目录。清理范围和路径设置见[工具链与命令行](../spec/toolchain-cli.md)。

### 核对多份配置下的缓存位置 {#cache-config-precedence}

想给本地和 CI 使用不同的缓存根目录，不必修改共享配置。先从空目录新建一个练习包：

```text
gugu new --bin cache-config
cd cache-config
```

在包根创建 `.gugu/config.toml`，写入：

```toml
[cache]
dir = ".from-workspace"
```

在包根另外保存两份同样结构的 `team.toml` 和 `job.toml`，把其中的 `dir` 分别改成 `.from-team` 和 `.from-job`。在没有设置 `GUGU_CACHE_DIR` 的终端中运行：

```text
gugu cache dir --offline --format json
gugu --config team.toml cache dir --offline --config job.toml --format json
gugu --config job.toml cache dir --offline --config team.toml --format json
```

查看每条 `cache-dir` 事件的 `payload.dir`：三次分别指向 `.from-workspace`、`.from-job` 和 `.from-team` 内的编译缓存子目录。这里不是把 `[cache].dir` 原样回显。对于同一个键，后写在命令行上的 `--config` 覆盖前面的；放在子命令前还是后不改变读取顺序。

如果设置了 `GUGU_CACHE_DIR`，它会覆盖这些配置文件。还想仅为这条命令指定位置，可以显式传 `--cache-dir`：

```text
gugu --config team.toml cache dir --offline --config job.toml --cache-dir .once-cache --format json
```

即使设置了环境变量，结果也会指向 `.once-cache` 内的缓存。这些查询不编译或清理，也不改写配置文件。

### 为一次构建隔离产物和缓存 {#isolated-build-cache}

想试验清理命令，又不想碰平时的缓存或构建产物，可以从空目录新建一个练习包：

```text
gugu new --bin cache-demo
cd cache-demo
gugu build --offline --target-dir .demo-out --cache-dir .demo-cache
gugu cache dir --cache-dir .demo-cache
gugu cache verify --cache-dir .demo-cache --format json
```

`--target-dir` 指定产物目录，程序在 `.demo-out/<目标>/bin/` 下。`--cache-dir` 指定缓存根目录；`cache dir` 显示 `.demo-cache` 内实际使用的编译缓存目录。第一次构建后，校验结果中的 `payload.checked` 大于 0，`payload.quarantined` 为 0。

先清理练习包的产物，再检查同一份缓存：

```text
gugu clean --target-dir .demo-out
gugu cache verify --cache-dir .demo-cache --format json
```

`.demo-out` 整个被删除，但 `.demo-cache` 中已检查的编译缓存还在。反过来，重建产物后也可以只清理编译缓存：

```text
gugu build --offline --target-dir .demo-out --cache-dir .demo-cache
gugu cache clean --cache-dir .demo-cache
gugu cache verify --cache-dir .demo-cache --format json
```

此时 `payload.checked` 为 0，刚生成的程序仍在 `.demo-out`。这些清理命令只针对练习中指定的目录；操作自定义目录前，请确认目录里没有自己要保留的内容。

## 让命令行入口调用同包的库 {#same-package-library}

运行 `gugu new --lib total-cli`，进入 `total-cli`。让库负责计算、命令行入口负责显示结果，不需要在清单中把本包声明为自己的依赖。把下面两个文件放在 `src/` 下：

`lib.gg`：

```gugu
//! 计算订单合计。

fn line_total(quantity: int, unit_price: int) int = quantity * unit_price

/// 练习订单的合计。
pub fn total() int = line_total(3, 14)
```

`main.gg`：

```gugu
//! 打印订单合计。
use std.io

use lib.{total}

fn main() {
    io.println("合计: ", total())
}
```

添加 `src/main.gg` 后会自动发现名为 `total-cli` 的 bin。在包根运行 `gugu run -q --offline`，得到：

<!-- docs-example: output -->
```text
合计: 42
```

`use lib.{total}` 从同一源码根的 `lib.gg` 导入公开函数。`line_total` 没有标记 `pub`，所以即使在同一个包里，`main.gg` 也不能导入它。

只检查库、不检查命令行入口时，运行 `gugu check --offline --lib`。想明确选定这个可执行目标时，运行 `gugu run -q --offline --bin total-cli`。

## 在检查时要求公开 API 有文档 {#public-api-docs-lint}

让 `missing_docs` 在检查时报告错误，可以及时发现缺少的公开文档，不必先生成 API 页面。用 `gugu new --lib api-notes` 创建库包，进入 `api-notes`，把 `src/lib.gg` 改成：

```gugu
//! 页码与每页条目上限。
#![deny(missing_docs)]

fn default_limit() int = 20

/// 返回一页最多展示的条目数。
pub fn page_limit() int = default_limit()
```

在包根目录运行 `gugu check --offline --lib`。上面的例子会通过：`//!` 说明模块的用途，`///` 说明对外公开的 `page_limit`。私有辅助函数 `default_limit` 不需要公开文档。

试着分别删掉 `//!` 或 `///` 一行再检查，两次都得到 `E0063`，指出缺的是模块文档还是公开函数文档。这个 lint 默认是警告；示例中的 `#![deny(missing_docs)]` 把它提升为错误。也可用 `gugu explain missing_docs` 查看说明。

## 把库的入口与实现文件分开 {#library-reexports}

让调用方从库入口导入函数，不必知道实现放在哪个文件。先在一个空目录中创建两个相邻的包，再给 `counter` 添加本地依赖：

```text
gugu new --lib parcels
gugu new --bin counter
cd counter
gugu add parcels --path ../parcels
```

在 `parcels/src/` 下放下面两个文件。实际计算留在 `rates.gg`，库入口只列出想从入口导出的名字。

`rates.gg`：

```gugu
//! 运费计算。
fn base_cost(pieces: int) int = pieces * 12

/// 返回件数对应的运费，含统一处理费。
pub fn quote(pieces: int) int = base_cost(pieces) + 6
```

`lib.gg`：

```gugu
//! 对外提供运费报价。
pub use rates.{quote}
```

接着把 `counter/src/main.gg` 改成下面的程序。调用方通过清单中的依赖别名 `parcels` 到达库入口，没有引用 `rates.gg`。

`main.gg`：

```gugu
//! 从本地库读取运费报价。
use parcels.{quote}
use std.io

fn main() {
    io.println("运费: ", quote(3))
}
```

在 `counter` 目录运行 `gugu run -q --offline`：

<!-- docs-example: output -->
```text
运费: 42
```

现在把 `parcels/src/rates.gg` 改名为 `parcel_rates.gg`，并在 `parcels/src/lib.gg` 中改用 `pub use parcel_rates.{quote}`。再次运行同一条命令，输出仍是 `运费: 42`，调用方不必修改。

`pub use` 不复制函数，也不会把 `base_cost` 变成公开项。即使直接从对应的实现模块导入，调用方也不能访问这个私有函数。库入口若只写 `use parcel_rates.{quote}`，`lib.gg` 自己可以用它，但调用方不能再从入口导入。完整规则见[声明与模块](../spec/declarations.md#module-imports)。

## 为多个可执行入口指定默认项 {#multiple-bin-default}

把日报和归档放在同一个包里，可以用默认入口运行日报，需要时再显式运行归档。用 `gugu new --lib dispatch-desk` 建一个没有 `src/main.gg` 的练习包，进入该目录。保留生成的 `src/lib.gg`，并创建下面两个入口。

将日报保存为 `src/bin/daily.gg`。

```gugu
//! 输出日报的处理件数。
use std.io

fn main() {
    io.println("日报：42")
}
```

日报入口的输出：

<!-- docs-example: output -->
```text
日报：42
```

将归档程序保存为 `src/bin/archive/main.gg`。目录形式适合把这个入口自己的模块放在同一目录。

```gugu
//! 输出归档的处理件数。
use std.io

fn main() {
    io.println("归档：7")
}
```

归档入口的输出：

<!-- docs-example: output -->
```text
归档：7
```

这两个路径自动产生 `daily` 和 `archive`，不需要写 `[[bin]]`。此时直接运行 `gugu run -q --offline` 会因为有多个 bin、但未指定默认项而退出并报告错误。在 `gugu.toml` 已有的 `[package]` 表中加入：

```toml
default-run = "daily"
```

现在可以这样运行：

```text
gugu run -q --offline
gugu run -q --offline archive
gugu run -q --offline --bin archive
```

第一条打印日报，后两条都打印归档。这里填写的是 bin 名，不是源文件路径；例如目录入口的名字是 `archive`，不是 `main`。如果把默认名误写成 `missing`，第一条会报错，不会改跑别的入口；后两条仍能运行，因为已显式指定目标。只有一个 bin 时可以不写 `default-run`。
