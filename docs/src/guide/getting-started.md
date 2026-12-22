# 语言入门

本章从一个空目录开始，创建并运行一个 Gugu 程序，再用测试验证循环的取值范围。语言规则见[语言规范](../spec/overview.md)。

## 准备命令行

先在终端运行 `gugu --version`。如果能看到版本号和 `host:` 开头的宿主目标，就可以直接新建包。

如果还没有 `gugu` 命令，可以从源码构建。先准备 Git、最新稳定版 Rust（含 Cargo）和本机的 C 编译、链接工具。已有源码时，只需在仓库根目录执行最后一条命令。

```text
git clone https://github.com/juzi5201314/gugu.git
cd gugu
cargo build --locked -p gugu-cli --bin gugu
```

默认产物是仓库里的 `target/debug/gugu`（Windows 下为 `gugu.exe`）。在仓库根目录把它所在的目录加到当前终端的搜索路径，切换到示例目录后也能直接运行 `gugu`：

- Bash 或 Zsh：`export PATH="$PWD/target/debug:$PATH"`
- PowerShell：`$env:Path = "$PWD\target\debug;$env:Path"`

如果自定义了 Cargo 的构建目录，把上面的 `target` 换成实际目录。再次运行 `gugu --version` 确认命令可用，然后在同一终端切换到准备存放示例的空目录。

## 新建包

```text
gugu new hello
cd hello
```

`gugu new hello` 默认创建可执行包，写入 `gugu.toml` 清单和 `src/main.gg` 入口。写成 `gugu new --bin hello` 也一样。想创建库包时用 `gugu new --lib hello`，入口是 `src/lib.gg`。已有目录可以用 `gugu init` 初始化，不会覆盖已有入口文件。

## 第一个程序

把 `src/main.gg` 的内容替换为下面的代码。程序从 `fn main()` 开始执行；省略返回类型时，返回值是 `()`。

```gugu
//! 打印问候语。
use std.io
fn main() {
    io.println("hello, gugu")
}
```

`//!` 开头的是模块说明。`use std.io` 导入 `io` 模块，`io.println` 打印一行。也可以用 `use std.io.{println}` 直接导入函数，调用时就写 `println("hello, gugu")`。详见[声明与模块](../spec/declarations.md)。

在 `hello` 目录执行 `gugu run`。编译信息之后是程序的输出：

<!-- docs-example: output -->
```text
hello, gugu
```

只想看到程序打印的这一行时，运行 `gugu run -q`。也可以用 `gugu run -q > result.txt` 保存输出，编译摘要不会写进文件。

## 用循环求平方和

把 `src/main.gg` 替换为下面的程序，计算 1、2、3 的平方和：

```gugu
//! 计算平方和。
use std.io

fn square(n: int) int = n * n

fn main() {
    let total = 0
    for n in 1..4 {
        total += square(n)
    }
    io.println("total = ", total)
}
```

再次执行 `gugu run`，程序输出：

<!-- docs-example: output -->
```text
total = 14
```

- `square` 的参数和返回值都是 `int`。参数列表后的 `int` 是返回类型，`=` 右边的表达式给出返回值。
- `let total = 0` 也可以写成 `let total: int = 0`。绑定默认可变，不用写 `mut`。
- `1..4` 包含起点 1，不包含终点 4。每轮循环都把 `square(n)` 加到 `total` 上，所以它依次变为 1、5、14。
- `io.println` 依次打印各个参数，不会自动加空格。最后一行也可以写成 `io.println(f"total = {total}")`，用 `{total}` 插入变量的值。浮点数可以直接打印，也可以用 `f"{3.5:.2}"` 保留两位小数，得到 `3.50`。详见[静态格式化](../spec/standard-library.md#static-formatting)。

试着把 `1..4` 改成 `1..5` 再运行一次。多算了 `4 * 4`，结果就变成 30。更多循环和分支写法见[表达式与语句](../spec/expressions.md)。

## 检查排版

把平方和程序第 7 行的 `let total = 0` 改成 `let total=0`，保留行首的四个空格。程序仍能通过 `gugu check`，但在 `hello` 目录运行 `gugu fmt --check` 会看到：

```text
格式差异：src/main.gg:7:14
```

`7:14` 表示第 7 行第 14 列，也就是 `=` 所在的位置。检查不会改文件。运行 `gugu fmt` 补回空格，再运行 `gugu fmt --check`，这次没有输出，退出码为 `0`。

`gugu check` 检查程序能否编译，`gugu fmt --check` 检查排版。提交前可以两条命令都跑一次。工作区用法见 [CLI 命令](../reference/cli.md#formatting)。

## 读懂诊断

在平方和示例的 `fn main()` 中，在 `let total = 0` 前临时加一行 `let spare = 3`，保持相同缩进。运行 `gugu check`：检查仍成功，但会看到 `warning[E0064]`。诊断下方的文件、行和列会定位到未使用的 `spare`。

把方括号里的诊断码交给 `gugu explain`，可以查看触发条件和修复建议。知道 lint 名时也可以直接用名称；不记得编号时列出目录。

```text
gugu explain E0064
gugu explain unused
gugu explain --list
```

前两条说明的是同一条 lint。这些查询不需要当前目录里有项目。删掉刚加的 `spare` 行，再运行 `gugu check`，警告就会消失。其它编号见[诊断码参考](../reference/diagnostics.md)。

## 让未使用的参数阻止编译 {#unused-lint-scope}

有时要保留一个暂时不用的参数，却不想放过模块里其它未读的值。沿用平方和程序（区间还是 `1..4`，上一步临时加的 `spare` 已删掉），把声明改成 `fn square(n: int, context: int) int = n * n`，循环里的调用改为 `square(n, 0)`。此时 `gugu check` 仍成功，但会对未使用的 `context` 报 `warning[E0064]`。

在 `src/main.gg` 的第一行、`//!` 之前加上 `#![deny(unused)]`。再次运行 `gugu check`，同一条诊断变成 `error[E0064]`，检查失败。`deny(unused)` 只提升当前模块中这条 lint 的级别，不把其它类型的警告都变成错误。

要保留这个参数，把 `context: int` 改为 `#[allow(unused)] context: int`。检查现在能通过，调用不需要再改。临时把 `let spare = 3` 加回 `main`，仍会报错：形参上的例外不影响其它形参、函数体或别的函数。验证完删掉 `spare`。

如果改用 `#![forbid(unused)]`，已有的 `#[allow(unused)]` 会触发 `E0040`，不再允许局部降级。对于确实打算保留但不用的参数，可以删除该 `allow`，把参数名改为 `_context`。这时 `gugu check` 再次通过，`gugu run -q` 仍打印 `total = 14`。级别与作用域的完整规则见[词法结构](../spec/lexical.md)。

## 编译与运行

```text
gugu build          # 物化到 target/<目标>/bin/
gugu run            # 编译并执行 bin target
gugu run -- args    # -- 之后是程序实参
gugu check          # 只检查，不物化镜像
```

`--target x86_64-windows` 交叉出 Windows 镜像；目标名见[平台与 ABI 参考](../spec/platform-abi.md)。

要在代码里使用 `--` 后的值，见[读取命令行实参](#program-arguments)。

## 跑测试

在 `hello` 下新建 `tests/range.gg`，验证 `1..4` 最后一次取到的是 3。`gugu test` 默认收集库和 `tests/` 下的测试，不收集 `src/main.gg` 里的测试。

```gugu-test
//! 检查区间的取值范围。
use std.test

/// 循环在右端点之前停止。
#[test]
fn range_stops_before_end() {
    let last = 0
    for n in 1..4 {
        last = n
    }
    test.assert_eq(last, 3)
}
```

在 `hello` 目录运行 `gugu test`，确认有 1 个测试通过。若看到 0 个测试，先检查 `tests/` 是否和 `src/` 在同一级目录。

完整的测试语义（`#[should_panic]`、`#[ignore]`、并行调度）见[测试](../spec/testing.md)与[测试教程](testing.md)。

## 单文件模式

不建包也能编译单个 `.gg` 文件：`gugu build path/to/main.gg`，产物写到当前目录。清单与 package 模型见[包、依赖与构建模型](../spec/packages-builds.md)。

## 读取命令行实参 {#program-arguments}

回到有 `gugu.toml` 的 `hello` 包，把 `src/main.gg` 改成下面的程序。它读取第一个用户实参，没有实参时用“世界”打招呼。

```gugu
//! 用传入的名字打招呼。
use std.env
use std.io

fn main() {
    let args = env.args()
    let Some(argument) = args.get(1) else {
        io.println("你好，世界")
        return
    }
    match argument.to_string() {
        Ok(name) => io.println("你好，", name),
        Err(_) => io.println("名字无法转换为文本"),
    }
}
```

```text
gugu run -q
gugu run -q -- "橘子 汽水"
gugu run -q -- --format
```

这三条依次打印 `你好，世界`、`你好，橘子 汽水` 和 `你好，--format`。引号让带空格的名字成为一个实参；`--` 之前的 `-q` 由工具链处理，`--` 之后即使看起来像选项，也只是传给程序的值。

`env.args()` 返回原生系统字符串 `OsString` 的列表。第 0 项是启动时给出的程序名，第一个用户实参在索引 1，所以用 `get(1)` 读取。没有那一项时得到 `None`；传入 `""` 则得到一个确实存在的空实参。`OsString` 不一定能转换为 Gugu 的 `string`，因此示例也处理了 `to_string()` 失败的情况。完整传参规则见[工具链与命令行](../spec/toolchain-cli.md)。

## 读取一个小文本文件 {#read-small-text-file}

在空目录新建一个练习包：

```text
gugu new --bin read-note
cd read-note
```

在 `gugu.toml` 同一目录创建 `note.txt`，用 UTF-8 保存下面这一行：

```text
午后有风。
```

把 `src/main.gg` 改为：

```gugu
//! 读取并打印一个小文本文件。
use std.fs
use std.io
use std.path.{Path}

fn main() Result[(), io.Error] {
    let text = fs.read_string(Path::from_string("note.txt"))?
    io.print(text)
    Ok(())
}
```

仍在包根目录执行 `gugu run -q --offline`，程序会打印 `午后有风。`。这里的 `note.txt` 是相对程序当前目录的路径，不是相对 `src/`。用 `io.print` 可以原样保留文件是否有末尾换行，而不是额外追加换行。

`fs.read_string` 读完整个文件并按 UTF-8 解码，适合这种小文本。空文件是成功读取，内容为空；文件不存在或无法解码则返回错误。`?` 在失败时直接把错误从 `main` 返回，程序把诊断写到标准错误并以非零状态退出，不会拿空文本代替错误。

## 从工作区运行并读取相对路径 {#run-working-directory}

把上节的 `read-note/` 放进一个新目录。在新目录创建 `gugu.toml`，把这个包登记为成员：

```toml
[workspace]
members = ["read-note"]
```

在工作区根的 `note.txt` 写入 `工作区根`，把 `read-note/note.txt` 改成 `成员目录`。保留上节的源码，从工作区根依次运行：

```text
gugu run -q --offline -p read-note
cd read-note
gugu run -q --offline
```

第一次打印 `工作区根`，第二次打印 `成员目录`。两次执行的是同一个包的程序；`-p read-note` 只选择包，不会为程序切换目录。因此从工作区根运行时，如果根下没有 `note.txt`，程序会报找不到文件，不会改读包里的同名文件。

`--target-dir` 也只决定产物写到哪里。要让程序按相对路径读取成员目录里的文件，先进入成员目录再运行。

## 区分没有值与零 {#option-match}

`Option[int]` 表示一个可能不存在的整数。读取 `Vec[int]` 的第一项时，`first()` 在集合为空时返回 `None`。首项恰好是零时，返回的却是 `Some(0)`。

用 `gugu new --bin first-score` 新建练习包，进入 `first-score`，把下面的代码保存到 `src/main.gg`：

```gugu
//! 区分没有第一项和第一项是零。
use std.io

fn print_first(first: Option[int]) {
    match first {
        Some(value) => io.println("第一项: ", value),
        None => io.println("没有第一项"),
    }
}

fn main() {
    let scores = Vec[int]::new()
    print_first(scores.first())
    scores.push(0)
    print_first(scores.first())
}
```

运行 `gugu run -q --offline`：

<!-- docs-example: output -->
```text
没有第一项
第一项: 0
```

`Some(value)` 把已有的整数绑定到 `value`，`None` 则没有可读取的整数。删除 `None` 分支又不提供兜底分支时，`gugu check` 会报 `E0042`，指出还有没处理的情况。完整的匹配规则见[模式](../spec/patterns.md)。

## 在当前函数内处理 `?` 的失败 {#local-try-result}

前面的读取文本示例用 `?` 从函数返回错误。如果还要在当前函数里处理错误，可以把可能失败的几步放进同一个 `try { ... }` 块。这里用两步检查计算阅读计划的末页：起始页和页数都必须大于零。

用 `gugu new --bin page-window` 新建包，进入 `page-window`，把以下代码保存到 `src/main.gg`：

```gugu
//! 验证阅读计划，处理失败后仍可继续。
use std.io

fn positive(value: int, message: string) Result[int, string] {
    if value <= 0 { return Err(message) }
    Ok(value)
}

fn show_window(first: int, count: int) {
    let end: Result[int, string] = try {
        let start = positive(first, "起始页必须大于零")?
        let pages = positive(count, "页数必须大于零")?
        start + pages - 1
    }
    match end {
        Ok(page) => io.println("末页: ", page),
        Err(reason) => io.println("计划无效: ", reason),
    }
    io.println("本次处理结束")
}

fn main() {
    show_window(4, 3)
    show_window(0, 0)
    show_window(4, 0)
}
```

运行 `gugu run -q --offline`：

<!-- docs-example: output -->
```text
末页: 6
本次处理结束
计划无效: 起始页必须大于零
本次处理结束
计划无效: 页数必须大于零
本次处理结束
```

两次检查都成功时，块尾的整数变成 `Ok(6)`，不需要在块内再写一层 `Ok`。起始页和页数都无效时，第一个 `?` 已结束当前块，因此只报告起始页错误。任一步失败时，`end` 得到相应的 `Err`，随后仍会执行块外的 `match` 和打印。`show_window` 不必返回 `Result`；是这个有类型标注的 `try` 表达式接收了错误，两步的错误类型都与它的 `string` 一致。完整规则见[表达式与语句](../spec/expressions.md#try-block)。

## 从环境变量读取应用设置 {#app-environment-setting}

给程序留一个可选的名字设置：没有设置时问候“世界”，显式设为空时关闭问候，设置了名字时就使用它。这三种情况不必挤成同一个空字符串。

用 `gugu new --bin env-greeting` 新建练习包，进入 `env-greeting`，把下面的代码保存到 `src/main.gg`：

```gugu
//! 用应用自己的环境变量设置问候对象。
use std.env
use std.io
use std.path.{OsString}

fn main() Result[(), env.Error] {
    let name = OsString::from_string("DEMO_GREETING_NAME")?
    match env.get(name)? {
        None => io.println("你好，世界"),
        Some(value) => {
            if value.is_empty() {
                io.println("已关闭问候")
            } else {
                match value.to_string() {
                    Ok(person) => io.println("你好，", person),
                    Err(_) => io.println("名字不是有效文本"),
                }
            }
        },
    }
    Ok(())
}
```

在 Bash 等兼容的 shell 中运行：

```sh
(unset DEMO_GREETING_NAME; gugu run -q --offline)
DEMO_GREETING_NAME='' gugu run -q --offline
DEMO_GREETING_NAME='橘子 汽水' gugu run -q --offline
```

三次依次打印：

```text
你好，世界
已关闭问候
你好，橘子 汽水
```

第一条只在子 shell 中取消设置；后两条只给各自执行的命令设置变量。当前 shell 里的原值不变，也不用改配置文件。`env.get` 成功后得到 `Option[OsString]`：未设置是 `None`，空值是存在的 `Some`。用 `is_empty()` 检查空值，需要显示文本时再调用 `to_string()`。如果读取环境时出错，`?` 返回错误，不会当成未设置。规则见[环境与虚拟 cwd](../spec/standard-library.md#process-environment)。

## 处理或明确舍弃返回值 {#must-use-return-value}

`Vec.pop()` 从末尾移除一项，并返回 `Option`：非空时是被移除的值，空时是 `None`。如果只想取消最后一项，可以明确舍弃返回值；如果要处理被移除的任务，就应读取它。

用 `gugu new --bin next-task` 新建练习包，进入 `next-task`，把下面的代码保存到 `src/main.gg`：

```gugu
#![deny(unused_must_use)]
//! 取消预览任务，再处理下一项。
use std.io

fn main() {
    let tasks = Vec[string]::new()
    tasks.push("整理笔记")
    tasks.push("预览")
    _ = tasks.pop()
    match tasks.pop() {
        Some(task) => io.println("处理：", task),
        None => io.println("没有任务"),
    }
}
```

运行 `gugu run -q --offline`：

<!-- docs-example: output -->
```text
处理：整理笔记
```

`_ = tasks.pop()` 仍会执行移除，只是不使用取出的值。试着把这行改成 `tasks.pop();` 或 `let _ = tasks.pop()`，再运行 `gugu check --offline`。`Option` 带 `#[must_use]`，这两种写法都没有处理返回值，因此会报 `error[E0061]`。移除开头的 `deny` 后仍会提示 `warning[E0061]`，但检查可以成功。恢复原写法即可消除诊断。

`Result` 也带这个标记。如果失败会影响后续操作，用 `match` 处理，或像[读取文本文件](#read-small-text-file)那样用 `?` 把错误交给调用者，而不是为了消除警告用 `_ =` 忽略它。完整规则见[必须使用的返回值](../spec/lexical.md#must-use-results)。

## 用 f-string 对齐报表列 {#format-report-columns}

把名称左对齐、数量右对齐，可以让每行更容易扫读。用 `gugu new --bin stock-report` 创建练习包，进入该目录，把下面的代码保存到 `src/main.gg`：

```gugu
//! 输出名称与数量两列。
use std.io

fn print_row(item: string, units: int, width: int) {
    io.println(f"| {item:<width$.width$} | {units:>4} |")
}

fn main() {
    print_row("pen", 7, 8)
    print_row("watercolor", 125, 8)
    print_row("box", 12000, 8)
}
```

运行 `gugu run -q --offline`：

<!-- docs-example: output -->
```text
| pen      |    7 |
| watercol |  125 |
| box      | 12000 |
```

- `<width$` 表示左对齐、至少占 `width` 个位置；`width$` 从当前作用域的 `int` 参数读取列宽。短名称右侧会补空格。
- `.width$` 是字符串精度，用同一个参数限制最多保留多少个 Unicode 标量。所以 `watercolor` 显示为 `watercol`。去掉 `.width$` 就只补齐短名称，不截断长名称。
- `>4` 表示右对齐、至少占四个位置。宽度不是上限，所以第三行完整保留 `12000`。

这里用 ASCII 商品名，便于看出各列占几个位置。文本精度不是终端显示宽度；宽字符或组合字符不一定在终端里对齐。完整规则见[静态格式化](../spec/standard-library.md#static-formatting)。

## 按字素簇截取标题预览 {#grapheme-preview}

要按读者看到的字符限制标题预览，不能把这个上限直接当作字节偏移；f-string 的[字符串精度](#format-report-columns)也只数 Unicode 标量。比如 `a\u{301}` 的字母和重音是两个标量，组合在同一个字素簇里；`🇨🇳` 也由两个标量组成，但通常显示为一面旗帜。

用 `gugu new --bin title-preview` 创建练习包，在 `src/main.gg` 中写下：

```gugu
//! 保留标题开头的完整字素簇。
use std.io

fn title_preview(title: string, limit: int) string {
    if limit <= 0 {
        return ""
    }
    let end = 0
    let remaining = limit
    for cluster in title.graphemes() {
        end += cluster.len()
        remaining -= 1
        if remaining == 0 {
            break
        }
    }
    title[..end]
}

fn main() {
    let title = "a\u{301}🇨🇳茶"
    io.println("两项：[", title_preview(title, 2), "]")
    io.println("上限较大：[", title_preview(title, 8), "]")
    io.println("空输入：[", title_preview("", 2), "]")
    io.println("零上限：[", title_preview(title, 0), "]")
    io.println("负上限：[", title_preview(title, -1), "]")
}
```

运行 `gugu run -q --offline`：

<!-- docs-example: output -->
```text
两项：[á🇨🇳]
上限较大：[á🇨🇳茶]
空输入：[]
零上限：[]
负上限：[]
```

`graphemes()` 每次给出一个完整的字素簇。先用这些片段的 `len()` 累加字节数，再把结果传给 `title[..end]`；前两项的结束偏移是 `11`，不是 `2`。切片保留原有 UTF-8 字节，不合并或改写组合重音。这里限制的是字素簇数，不是终端列宽；切片规则见[可变 COW string](../spec/standard-library.md#mutable-cow-string)。

## 用 `map_err` 转换错误类型 {#adapt-result-errors}

`label` 返回 `Result[string, LabelError]`，它调用的 `checked_copies` 却返回 `Result[int, CopiesError]`。在类型不同的情况下，`?` 不会自动把底层错误转换成外层错误。先用 `map_err` 包一层，就能保留出错的份数，再用 `?` 把它返回给调用方。

把下面的代码放到包的 `src/main.gg`，执行 `gugu run -q --offline`：

```gugu
//! 把底层份数错误保留在标签错误中。
use std.io

enum CopiesError { NonPositive(int) }
enum LabelError { Copies(CopiesError), EmptyTitle }

fn checked_copies(copies: int) Result[int, CopiesError] {
    if copies < 1 { return Err(CopiesError::NonPositive(copies)) }
    Ok(copies)
}

fn label_copies_error(error: CopiesError) LabelError = LabelError::Copies(error)

fn label(title: string, copies: int) Result[string, LabelError] {
    let count = checked_copies(copies).map_err(label_copies_error)?
    if title == "" { return Err(LabelError::EmptyTitle) }
    Ok(f"{title} × {count}")
}

fn show(result: Result[string, LabelError]) {
    match result {
        Ok(text) => io.println(text),
        Err(LabelError::Copies(CopiesError::NonPositive(count))) =>
            io.println("无效份数: ", count),
        Err(LabelError::EmptyTitle) => io.println("标题为空"),
    }
}

fn main() {
    show(label("草稿", 2))
    show(label("草稿", 0))
    show(label("", 2))
}
```

<!-- docs-example: output -->
```text
草稿 × 2
无效份数: 0
标题为空
```

`map_err` 保留 `Ok` 中的值，只在 `Err` 时调用 `label_copies_error`。份数无效时，`?` 直接从 `label` 返回包装后的错误，不再检查标题。份数有效时，标题错误仍能单独报告。试着删掉 `.map_err(label_copies_error)`、留下 `?`，检查时会收到 `E0041`，提示 `CopiesError` 与 `LabelError` 的类型不一致。若要改变的是成功值，用 `map`。失败出口的完整规则见[`Try` 接口](../spec/traits.md#try)。

## 在 `match` 里先处理例外 {#prioritize-match-arms}

取货单已取消时不安排货架。可取的订单先看是否需要冷藏，剩下的再按件数分到大件架或普通架。把下面的程序放到包的 `src/main.gg`，运行 `gugu run -q --offline`：

```gugu
//! 按取货单状态安排货架。
use std.io

enum PickupOrder {
    Cancelled,
    Ready { pieces: int, chilled: bool },
}

fn shelf(order: PickupOrder) string {
    match order {
        PickupOrder::Cancelled => "已取消",
        PickupOrder::Ready { chilled: true, .. } => "冷藏柜",
        PickupOrder::Ready { pieces, .. } if pieces > 2 => "大件架",
        PickupOrder::Ready { .. } => "普通架",
    }
}

fn main() {
    io.println(shelf(PickupOrder::Cancelled))
    io.println(shelf(PickupOrder::Ready { pieces: 4, chilled: true }))
    io.println(shelf(PickupOrder::Ready { pieces: 4, chilled: false }))
    io.println(shelf(PickupOrder::Ready { pieces: 2, chilled: false }))
}
```

<!-- docs-example: output -->
```text
已取消
冷藏柜
大件架
普通架
```

`Ready { chilled: true, .. }` 只检查 `chilled`，`..` 忽略未写出的字段。下一臂先匹配 `Ready` 并绑定 `pieces`，再检查 `if pieces > 2`。这个 `if` 叫守卫；为假时继续尝试下一臂。既需要冷藏又超过两件的订单符合两条规则，但冷藏臂在前，所以四件冷藏订单仍去冷藏柜。交换这两臂就会把它分到大件架。

最后的 `Ready { .. }` 不带守卫，接住前两条规则都没选中的可取订单。删掉它试试：两件且不冷藏的订单就没有分支，`gugu check --offline` 会报 `E0042`。带这种运行时守卫的臂不计入穷尽性检查。这里用显式的 `Ready` 做兜底，而不是给整个 `match` 写 `_`；以后增加新订单状态时，编译器还会提示补上分支。规则见[模式](../spec/patterns.md)。

## 把清理放在正确的退出点 {#defer-cleanup-boundaries}

登记时，临时预览和编号只在准备块内有用，而登记本身要等外层确认后再结束。下面只用打印展示这些动作何时执行。把程序放到包的 `src/main.gg`，运行 `gugu run -q --offline`：

```gugu
//! 对照块退出的 defer 和函数退出的 defer ret。
use std.io

fn register(available: bool) int {
    {
        defer ret { io.println("结束登记") }
        defer { io.println("归还编号") }
        if !available {
            io.println("缺少材料")
            return 0
        }
        defer { io.println("清空预览") }
        io.println("准备完成")
    }
    io.println("确认登记")
    1
}

fn main() {
    let first = register(false)
    io.println("结果：", first)
    let second = register(true)
    io.println("结果：", second)
}
```

<!-- docs-example: output -->
```text
缺少材料
归还编号
结束登记
结果：0
准备完成
清空预览
归还编号
确认登记
结束登记
结果：1
```

- 缺少材料时，`return` 离开准备块并返回函数。已登记的“归还编号”和“结束登记”仍会执行；尚未到达“清空预览”的 `defer`，所以不会清空。
- 正常走到准备块末尾时，普通 `defer` 按后登记先执行的顺序清空预览、归还编号。准备块里登记的 `defer ret` 不在这里执行，而是等函数完成“确认登记”后才结束登记。

试着只去掉 `defer ret` 里的 `ret`。成功路径会先打印“结束登记”，再打印“确认登记”；提前返回路径的清理顺序不变。用普通 `defer` 清理只在当前块内使用的状态，用 `defer ret` 把清理推迟到函数退出。完整规则见[`defer`](../spec/expressions.md#defer)。

## 把实参原样用作文件路径 {#open-native-path-argument}

[读取命令行实参](#program-arguments)里的问候程序把名字转成了文本。如果实参是要打开的文件路径，就不用先转成 `string`。用 `gugu new --bin show-note --offline` 新建练习包，进入 `show-note`，把下面的程序保存为 `src/main.gg`：

```gugu
//! 按原生路径读取一个 UTF-8 文本文件。
use std.env
use std.fs
use std.io
use std.path.{Path}

fn main() Result[(), io.Error] {
    let args = env.args()
    let Some(argument) = args.get(1) else {
        io.println("用法：show-note <路径>")
        return Ok(())
    }
    let path = Path::from_os(argument)
    let text = fs.read_string(path)?
    io.print(text)
    Ok(())
}
```

在包目录创建 UTF-8 文本 `周末 清单.txt`，写入“复核清单。”并换行。然后运行：

```text
gugu run -q --offline -- "周末 清单.txt"
```

引号把带空格的路径作为一个实参，`--` 把它交给程序。程序打印原样正文和换行。不传路径时只打印用法，不读文件。

`env.args()` 的元素是 `OsString`。直接传给 `Path::from_os` 可以保留原生路径；例如在 Linux 上，即使文件名不是合法 UTF-8，程序也可以打开。如果用 `gugu run` 处理这样的数据文件，把它放在包目录外：构建仍要求包内输入的文件名是合法 UTF-8。不要先用 `to_string_lossy()` 再构造路径：显示用的替换字符可能让程序读到另一个文件。另一方面，`fs.read_string` 仍要求**文件内容**是合法 UTF-8，路径不转码不代表内容不解码。详见[程序实参的规则](../spec/standard-library.md#process-environment)。

## 分开生成简报与调试信息 {#display-and-debug}

读者想看到货品和数量，调试时却更需要知道值的类型和字段。可以给同一个类型分别实现 `Print` 和 `Debug`，不用把简报拼成固定的调试文本。

用 `gugu new --bin shipment-display` 创建练习包，进入该目录，把下面的代码保存为 `src/main.gg`：

```gugu
//! 同一批货物的显示文本与调试文本。
use std.io

struct Shipment {
    item: string
    count: int
}

impl Print for Shipment {
    fn print(self: &Self, out: &Formatter) {
        out.write_str(self.item)
        out.write_str(" × ")
        self.count.print(out)
    }
}

impl Debug for Shipment {
    fn debug(self: &Self, out: &Formatter) {
        let record = out.debug_struct("Shipment")
        record.field("item", &self.item).field("count", &self.count).finish()
    }
}

fn main() {
    let shipment = Shipment { item: "paper", count: 3 }
    io.println(shipment)
    io.println(f"摘要：{shipment}")
    io.println(f"{shipment:?}")
    io.println(f"{shipment:#?}")
}
```

运行 `gugu run -q --offline`：

<!-- docs-example: output -->
```text
paper × 3
摘要：paper × 3
Shipment { item: "paper", count: 3 }
Shipment {
    item: "paper",
    count: 3,
}
```

- `io.println(shipment)` 和没有格式码的 `{shipment}` 都走 `Print`。实现只往收到的 `Formatter` 追加文本，不直接写终端；数量的十进制转换交给 `int` 自己的 `Print`。
- `:?` 和 `:#?` 都走 `Debug`。`field` 按调用顺序格式化字段，`finish()` 补齐结束定界符。`#` 让同一个 builder 改用逐行缩进，不必在实现里分两条路径。字符串字段的引号来自字符串自身的 `Debug`。

试着只删掉 `impl Debug`，再运行 `gugu check --offline`。两个调试插值会报 `E0038`，提示缺少 `Debug`；直接打印和默认插值不受影响。反过来只删掉 `impl Print`，直接打印和默认插值会报缺少 `Print`，调试插值不受影响。调试文本是给人看的，不要把它当成文件交换格式。完整规则见[静态格式化](../spec/standard-library.md#static-formatting)。

## 用 NFC 比较标签查找键 {#nfc-label-lookup}

两个标签看起来相同，原始字节却可能不同。例如 `é` 可以是一个 Unicode 标量（U+00E9），也可以写成 `e` 加组合重音（U+0301）。Gugu 的字符串默认按 UTF-8 字节比较，不会自动把这两种写法当成同一个键。

用 `gugu new --bin label-match` 创建练习包，进入该目录，把下面的代码保存到 `src/main.gg`。查找时把已保存的标签和新输入都转成 NFC，显示时仍保留原拼写。

```gugu
//! 保留标签的原拼写，另存查找键。
use std.io
use std.text.{NormalizationForm}

fn lookup_key(label: string) string = label.normalize(NormalizationForm::NFC)

fn main() {
    let saved = "Caf\u{e9}"
    let query = "Cafe\u{301}"
    let saved_key = lookup_key(saved)
    let query_key = lookup_key(query)
    io.println("原字符串相等：", saved == query, "，NFC 键相等：", saved_key == query_key)
    io.println("输入仍未改写：", query != query_key, "，大写仍不同：", saved_key != lookup_key("CAF\u{c9}"))
}
```

运行 `gugu run -q --offline`：

<!-- docs-example: output -->
```text
原字符串相等：false，NFC 键相等：true
输入仍未改写：true，大写仍不同：true
```

`normalize` 返回一个字符串，不改写原值。这里 `query` 与 `query_key` 仍因字节不同而不相等；用 `saved_key` 和 `query_key` 比较才能匹配。NFC 只归一化规范等价的形式，不做大小写折叠，所以 `CAFÉ` 仍是不同的键。完整规则见[字符串规范](../spec/standard-library.md#mutable-cow-string)。

## 只在未填写时使用默认预设 {#optional-preset-transpose}

报表的篇幅预设可以不填。没填时出 4 页；填了 `brief` 或 `full` 时用指定的页数；填错时应报告错误，而不是悄悄按缺省处理。

程序先用 `map` 把可选文本变为 `Option[Result[int, string]]`。这样，没有填写仍然是 `None`，而填写但不合法是 `Some(Err(...))`。调用 `transpose()` 得到 `Result[Option[int], string]`，就可以用 `?` 先处理错误，再给缺失值设默认。

把下面的代码放到包的 `src/main.gg`，执行 `gugu run -q --offline`：

```gugu
//! 区分缺失、有效和无效的报表预设。
use std.io

fn page_count(preset: Option[string]) Result[int, string] {
    let checked = preset.map(fn(name: string) Result[int, string] {
        if name == "brief" { return Ok(2) }
        if name == "full" { return Ok(8) }
        Err("未知预设")
    })
    let pages = checked.transpose()?
    Ok(pages.unwrap_or(4))
}

fn print_pages(preset: Option[string]) {
    match page_count(preset) {
        Ok(pages) => io.println("页数: ", pages),
        Err(reason) => io.println("配置错误: ", reason),
    }
}

fn main() {
    print_pages(None)
    print_pages(Some("brief"))
    print_pages(Some("full"))
    print_pages(Some("other"))
}
```

<!-- docs-example: output -->
```text
页数: 4
页数: 2
页数: 8
配置错误: 未知预设
```

`None` 转成 `Ok(None)`，所以可以继续使用默认页数；`Some(Ok(2))` 转成 `Ok(Some(2))`，保留指定值；`Some(Err(...))` 则转成 `Err(...)`，在取默认值之前就由 `?` 返回。

## 分开保存程序数据和运行提示 {#separate-data-and-notices}

命令行程序的结果往往要交给下一步处理。用 `io.println` 把数据写到标准输出，用 `io.eprintln` 把给人看的提示写到标准错误。就算程序在两行数据之间打印提示，提示也不必进入数据文件。

把下面的程序保存到练习包的 `src/main.gg`：

```gugu
//! 数据和预览提示写入不同的流。
use std.io

fn main() {
    io.println("sku,count")
    io.eprintln("提示: 这是库存预览")
    io.println("paper,3")
}
```

在包根目录使用 Bash 或兼容的 shell 运行。这里的重定向由 shell 执行，不是 Gugu 语法：

```text
gugu run -q --offline > preview.csv 2> preview.log
```

`preview.csv` 只保存标准输出，可直接作为本例的 CSV 数据：

<!-- docs-example: output -->
```text
sku,count
paper,3
```

`preview.log` 保存标准错误。本例成功运行时内容是：

```text
提示: 这是库存预览
```

`-q` 让工具链少输出构建过程，不会隐藏程序自己写的提示。此次运行的退出码仍是 0：写标准错误不等于运行失败。脚本要判断成功与否，应检查退出码，而不是日志文件是否为空。

## 把计价规则传给同一个函数 {#invoice-callback}

每本练习册 12 元。先按本数计算小计，再根据所选规则得到应付金额。只写一次小计计算，把随场景变化的规则作为函数参数。把下面的程序放到练习包的 `src/main.gg`，运行 `gugu run -q --offline`：

```gugu
//! 给同一个账单函数传入不同的计价规则。
use std.io

fn invoice(copies: int, rule: fn(int) int) int = rule(copies * 12)

fn no_discount(subtotal: int) int = subtotal

fn bulk_discount(subtotal: int) int {
    if subtotal >= 60 {
        subtotal - 10
    } else {
        subtotal
    }
}

fn main() {
    io.println("五本原价: ", invoice(5, no_discount))
    io.println("四本满减: ", invoice(4, bulk_discount))
    io.println("五本满减: ", invoice(5, bulk_discount))
    io.println("五本半价: ", invoice(5, fn(subtotal: int) int = subtotal / 2))
}
```

<!-- docs-example: output -->
```text
五本原价: 60
四本满减: 48
五本满减: 50
五本半价: 30
```

`rule: fn(int) int` 表示规则接收一个 `int`，返回一个 `int`。传入 `bulk_discount` 时不加括号：传的是函数本身，`invoice` 算出小计后才调用它。只用一次的半价规则可以直接写成没有名字的 `fn(subtotal: int) int = …`；它和具名函数在这里使用相同的参数类型。类型 `fn(int) int` 不写参数名，具体函数的参数表才写 `subtotal`。更多写法见[函数与闭包](../spec/functions.md)。

## 在计数溢出时拒绝新增批次 {#bounded-batch-count}

登记表用一个 `u8` 字段记录件数，最多能存 255。新批次加进去之前先检查和能不能表示：刚好达到 255 可以登记，超过才拒绝。把下面的程序保存到练习包的 `src/main.gg`，运行 `gugu run -q --offline`：

```gugu
//! 区分刚好达到计数上限和溢出。
use std.io

fn show_batch(current: u8, added: u8) {
    match current.checked_add(added) {
        Some(count) => io.println("接受，登记数: ", count),
        None => io.println("拒绝；直接相加会得到: ", current + added),
    }
}

fn main() {
    show_batch(240, 7)
    show_batch(250, 5)
    show_batch(250, 6)
}
```

<!-- docs-example: output -->
```text
接受，登记数: 247
接受，登记数: 255
拒绝；直接相加会得到: 0
```

`checked_add` 的结果是 `Option[u8]`。最后一批中两个实参都能用 `u8` 表示，但它们的和 256 不能，所以结果是 `None`。直接用 `+` 会环绕成 0，无法区分是没有登记件数还是超了上限。示例只显示这个值来作对照，不把它当作登记结果。如果需要拒绝而不是截到上限，就不要用 `saturating_add` 代替检查。整数方法的完整规则见[标准库规范](../spec/standard-library.md)。

## 只在第一个等号处分开设置 {#split-setting-once}

简易设置写成 `名称=值`。值里可以再有等号，也可以明确留空；没有分隔符则不是一条设置。把下面的程序保存到练习包的 `src/main.gg`，运行 `gugu run -q --offline`：

```gugu
//! 拆开一条设置，不丢失值里其余的等号。
use std.io

fn show(setting: string) {
    match setting.split_once("=") {
        Some((name, value)) => {
            if name.is_empty() {
                io.println("忽略: 缺少名称")
            } else {
                io.println(name, " -> [", value, "]")
            }
        }
        None => io.println("忽略: 缺少等号"),
    }
}

fn main() {
    show("标题=季度=总结")
    show("备注=")
    show("备注")
    show("=草案")
}
```

<!-- docs-example: output -->
```text
标题 -> [季度=总结]
备注 -> []
忽略: 缺少等号
忽略: 缺少名称
```

`split_once` 返回 `Option[(string, string)]`。`Some((name, value))` 同时取出两段：`备注=` 有分隔符，所以值是空字符串；只有 `备注` 才得到 `None`。空名称也是一次成功的拆分，由这个程序自己拒绝。除去第一个等号外，`split_once` 不会改写其余字符，也不会修剪空白。其它字符串操作见[可变 COW string](../spec/standard-library.md#mutable-cow-string)。

## 记录失败，但把错误原样交出去 {#observe-result-error}

字号校验失败时，校验层希望先记下原因，预览入口仍需要决定怎样把错误告诉读者。用 `inspect_err` 在两层之间观察错误，不把它改成另一个错误，也不把失败当作成功。将下面的程序保存到练习包的 `src/main.gg`，运行 `gugu run -q --offline`：

```gugu
//! 先记录校验错误，再照常处理这个 Result。
use std.io

fn validate_size(size: int) Result[int, string] {
    if size < 8 || size > 24 {
        return Err("字号须在 8 到 24 之间")
    }
    Ok(size)
}

fn log_error(reason: string) {
    io.println("记录: ", reason)
}

fn preview(size: int) {
    let checked = validate_size(size).inspect_err(log_error)
    match checked {
        Ok(value) => io.println("预览字号: ", value),
        Err(reason) => io.println("无法预览: ", reason),
    }
}

fn main() {
    preview(16)
    preview(26)
}
```

<!-- docs-example: output -->
```text
预览字号: 16
记录: 字号须在 8 到 24 之间
无法预览: 字号须在 8 到 24 之间
```

字号 16 通过时不会调用 `log_error`。字号 26 失败时，`log_error` 在 `inspect_err` 返回前执行一次，后续 `match` 仍拿到同一个 `Err`。示例把两层的输出都写到标准输出，便于看到先后顺序。这里只记录，不改变错误类型；需要换成调用者的错误类型时，用 [`map_err`](#adapt-result-errors)。

## 用同一段泛型代码统计变化 {#count-sample-changes}

按时间收到多条读数时，可以数一数相邻两项有多少次变化。连续收到同一个值不计数；从 3 变到 5 再回到 3，仍算两次变化。同一个函数也能统计房间状态：只需要判断两项是否相等，不需要给状态排序。

把下面的代码保存为练习包的 `src/main.gg`，运行 `gugu run -q --offline`：

```gugu
//! 用同一个函数统计不同类型的相邻状态变化。
use std.io

#[derive(Eq)]
struct RoomState {
    occupied: bool
    reserved: bool
}

fn count_changes[T: Eq](samples: &[T]) int {
    let changes = 0
    for index in 1..samples.len() {
        if samples[index - 1] != samples[index] {
            changes += 1
        }
    }
    changes
}

fn main() {
    let levels = [3, 3, 5, 5, 3]
    let free = RoomState { occupied: false, reserved: false }
    let taken = RoomState { occupied: true, reserved: false }
    let held = RoomState { occupied: false, reserved: true }
    let rooms = [free, taken, taken, held, free]
    let first = [3]
    let level_samples: &[int] = &levels
    let room_samples: &[RoomState] = &rooms
    let first_sample: &[int] = &first
    io.println("读数变化: ", count_changes(level_samples))
    io.println("房间状态变化: ", count_changes(room_samples))
    io.println("单条读数的变化: ", count_changes(first_sample))
}
```

<!-- docs-example: output -->
```text
读数变化: 2
房间状态变化: 3
单条读数的变化: 0
```

`T: Eq` 允许函数用 `!=` 比较同一种类型的样本。调用时从切片推断出 `int` 或 `RoomState`。整数本来就有 `Eq`；房间状态通过 `#[derive(Eq)]` 比较两个字段，不必实现 `Ord` 或 `Clone`。循环从第二项开始，每项只与前一项比较；只有一条读数时没有相邻对，结果是 0。

更多写法见[接口、实现与特化：约束](../spec/traits.md#trait-bounds)。

## 用闭包保留各自的取号状态 {#separate-ticket-counters}

自取从 100 号开始，配送从 500 号开始。两个入口需要分别取号；自取服务和前台则要共用一条序列。用一个创建函数返回闭包：每次创建有自己的下一个号码，把同一个取号函数赋给另一个变量则继续使用原来的号码。

把下面的程序保存为练习包的 `src/main.gg`，运行 `gugu run -q --offline`：

```gugu
//! 分别创建两个取号函数，并共享其中一个。
use std.io

fn make_ticket_counter(first: int) fn() int {
    let next = first
    return fn() int {
        let number = next
        next += 1
        number
    }
}

fn main() {
    let pickup = make_ticket_counter(100)
    let delivery = make_ticket_counter(500)
    let pickup_desk = pickup

    io.println("自取: ", pickup())
    io.println("配送: ", delivery())
    io.println("自取前台: ", pickup_desk())
    io.println("自取: ", pickup())
    io.println("配送: ", delivery())
}
```

<!-- docs-example: output -->
```text
自取: 100
配送: 500
自取前台: 101
自取: 102
配送: 501
```

`make_ticket_counter` 返回一个不接收参数、每次返回一个 `int` 的函数值。闭包读写它捕获的 `next`，所以创建函数返回后也能接着取号。两次调用 `make_ticket_counter` 各自创建一个 `next`；`let pickup_desk = pickup` 没有再次创建闭包，而是复制同一个函数句柄。前台取走 101 后，自取的下一号是 102，配送仍继续到 501。

更多规则见[函数与闭包：捕获语义](../spec/functions.md#capture-semantics)。

## 用切片模式拆出首尾和中间 {#summarize-lap-slices}

记录跑步每圈用时后，想分别显示第一圈、最后一圈和中间各圈的用时总和。记录可能还没有开始，也可能只有一圈。用同一个 `match` 按实际长度处理，不用先计算最后一项的下标。

把下面的程序保存到练习包的 `src/main.gg`，运行 `gugu run -q --offline`：

```gugu
//! 按实际圈数区分空记录、单圈和有首尾的记录。
use std.io

fn summarize_laps(laps: &[int]) {
    match laps {
        [] => io.println("暂无圈速"),
        [only] => io.println("单圈: ", only, " 秒"),
        [first, middle @ .., last] => {
            let total = 0
            for seconds in middle {
                total += seconds
            }
            io.println("首尾: ", first, " / ", last, " 秒；中间合计: ", total, " 秒")
        }
    }
}

fn main() {
    let times = [62, 60, 59, 64]
    summarize_laps(times[..0])
    summarize_laps(times[..1])
    summarize_laps(times[..2])
    summarize_laps(times[..])
}
```

<!-- docs-example: output -->
```text
暂无圈速
单圈: 62 秒
首尾: 62 / 60 秒；中间合计: 0 秒
首尾: 62 / 64 秒；中间合计: 119 秒
```

`[]` 匹配空切片；`[only]` 只匹配恰好一项。最后一个模式至少要有两项，`first` 和 `last` 分别取当前视图的首尾，`middle @ ..` 则绑定两者之间的切片。两圈时中间是空切片，总和为 0；四圈时只加中间的 60 和 59，不把首尾算进去。更多写法见[模式语法](../spec/patterns.md#pattern-syntax)。

## 区分交换字节与反转位 {#fixed-width-byte-bit-order}

读到一个由两个字节组成的记录标记时，可以用十六进制看看交换前后的差别。先用 `u16` 固定为 16 位：同一个数若选用更宽的类型，反转所覆盖的位也更多。

把下面的程序保存到练习包的 `src/main.gg`，运行 `gugu run -q --offline`：

```gugu
//! 在同一个 16 位标记上比较交换字节与反转全部位。
use std.io

fn main() {
    let tag: u16 = 0x1234
    let swapped = tag.swap_bytes()
    let reversed = tag.reverse_bits()
    let bytes_back = swapped.swap_bytes()
    let bits_back = reversed.reverse_bits()
    io.println(f"原标记: {tag:04x}")
    io.println(f"交换字节: {swapped:04x}，反转位: {reversed:04x}")
    io.println(f"再做一遍: {bytes_back:04x} / {bits_back:04x}")
}
```

<!-- docs-example: output -->
```text
原标记: 1234
交换字节: 3412，反转位: 2c48
再做一遍: 1234 / 1234
```

`1234` 由 `12` 和 `34` 两个字节组成。`swap_bytes()` 只交换它们，所以得到 `3412`。如果把 16 个二进制位全部倒过来，两个字节内部的位也会反转，`reverse_bits()` 因而得到 `2c48`。两种方法都返回新的 `u16`，同一操作再做一次就还原标记。格式说明 `04x` 只把数值显示为至少四位的十六进制，不会重新排列位，也不读写文件。相关规则见[类型系统](../spec/types.md)。

## 按文本用途选择大小写比较 {#choose-case-comparison}

已知只使用 ASCII 字母的选项名，可以用 `eq_ignore_ascii_case` 对比，避免先构造小写副本。若标签面向用户，且产品需要忽略 Unicode 大小写，则对比较的两边使用 `case_fold()`，另外保留原文用于显示。

把下面的程序保存为练习包的 `src/main.gg`，运行 `gugu run -q --offline`：

```gugu
//! 分别比较 ASCII 选项和可展示的 Unicode 标签。
use std.io

fn main() {
    let flag = "VERBOSE"
    let displayed = "Fußweg"
    let query = "FUSSWEG"

    io.println("ASCII 选项: ", flag.eq_ignore_ascii_case("verbose"))
    io.println("ASCII 标签: ", displayed.eq_ignore_ascii_case(query))
    io.println("小写结果: ", displayed.to_lowercase(), " / ", query.to_lowercase())
    io.println("折叠键相同: ", displayed.case_fold() == query.case_fold())
    io.println("显示标签: ", displayed)
}
```

<!-- docs-example: output -->
```text
ASCII 选项: true
ASCII 标签: false
小写结果: fußweg / fussweg
折叠键相同: true
显示标签: Fußweg
```

`eq_ignore_ascii_case` 只忽略 ASCII 字母的大小写，因此不把 `ß` 和 `SS` 当作相同。转小写也不能替代折叠：两个小写结果仍然不同，但默认 Unicode 折叠会把 `ß` 映射为 `ss`，比较键因而相同。`case_fold()` 不改原文，也不做 Unicode 规范化或按某种语言排序。详见 [Unicode 文本](../spec/standard-library.md#unicode-text)。

## 校准值相减时保留低位 {#fma-calibration}

若先乘一个系数、再扣掉一个接近的基准，最终想要的可能正是乘积低位的一点差值。下面用 `f32` 对照先存下乘积再相加，以及用 `fma` 只对最后的结果舍入一次。

把下面的程序保存为练习包的 `src/main.gg`，运行 `gugu run -q --offline`：

```gugu
//! 比较 f32 校准计算的两种舍入方式。
use std.io

fn main() {
    let scale: f32 = 4097.0
    let bias: f32 = -16785408.0
    let product = scale * scale
    let separate = product + bias
    let fused = scale.fma(scale, bias)

    io.println("乘法舍入后: ", product)
    io.println("分别计算: ", separate)
    io.println("一次舍入: ", fused)
}
```

<!-- docs-example: output -->
```text
乘法舍入后: 16785408
分别计算: 0
一次舍入: 1
```

`4097 × 4097` 精确等于 16,785,409，但两个相邻的 `f32` 只能表示 16,785,408 和 16,785,410。乘积正好居中，按取偶规则先舍入到 16,785,408，再加负的基准就得到 0。`scale.fma(scale, bias)` 对乘加的精确结果 1 只舍入一次，所以保留了这个差值。若规则要求先把乘积单独舍入，就应保留两步。自由函数 `std.math.fma` 使用 `f64`；要保持 `f32`，用这里的方法写法。见[机器数值与数学](../spec/standard-library.md#machine-math)。

## 在样板文字中保留反斜杠与花括号 {#raw-display-templates}

展示一份待填写的样板时，可以用 `raw"..."` 照写 `\n` 和 `{room}`，而不把它们变成换行或插值。若样板本来就跨行，用 `raw"""..."""` 保留实际换行。

把下面的程序保存为练习包的 `src/main.gg`，运行 `gugu run -q --offline`：

```gugu
//! 打印单行和多行的展示模板。
use std.io

fn main() {
    let literal = raw"保留 \n 与 {room}"
    let label = raw"标签 \"待核对\"，分隔符 \\"
    let poster = raw"""地点: "阅览室"
牌号: {room}"""

    io.println(literal)
    io.println(label)
    io.println(poster)
}
```

<!-- docs-example: output -->
```text
保留 \n 与 {room}
标签 "待核对"，分隔符 \
地点: "阅览室"
牌号: {room}
```

`raw` 不是完全不处理反斜杠：`\"` 写出一个双引号，`\\` 写出一个反斜杠，所以上面的标签行只显示一个结尾的反斜杠。`raw"""..."""` 允许正文包含单个双引号，源码中的实际换行也留在结果中。若需要把变量的值填进花括号，改用 `f"..."`，不要期待 `raw` 自动替换它。完整规则见[字符串与字节](../spec/lexical.md#string-literals)。

## 把负坐标划进固定宽度的区块 {#tile-negative-coordinates}

将一行网格每 4 格分成一个区块：区块 0 包含坐标 0 到 3，区块 -1 包含 -4 到 -1。格内偏移从 0 数到 3。整数除法向零截断，所以直接把负坐标的商和余数当作区块号和格内偏移，可能得到负偏移。

把下面的程序保存为练习包的 `src/main.gg`，运行 `gugu run -q --offline`：

```gugu
//! 把一维坐标换成区块号和格内偏移。
use std.io

fn locate(x: int) (int, int) {
    let width = 4
    let block = x / width
    let cell = x % width
    if cell < 0 {
        return (block - 1, cell + width)
    }
    (block, cell)
}

fn show(x: int) {
    let (block, cell) = locate(x)
    io.println(x, " -> 区块 ", block, ", 格 ", cell)
}

fn main() {
    io.println("直接使用 / 和 %: ", -5 / 4, ", ", -5 % 4)
    show(-5)
    show(-4)
    show(-1)
    show(0)
    show(5)
}
```

<!-- docs-example: output -->
```text
直接使用 / 和 %: -1, -1
-5 -> 区块 -2, 格 3
-4 -> 区块 -1, 格 0
-1 -> 区块 -1, 格 3
0 -> 区块 0, 格 0
5 -> 区块 1, 格 1
```

对 `-5`，直接相除得到 `(-1, -1)`，表示从区块 -1 的起点再往左一格。退到区块 -2，并把余数加上宽度 4，就得到合法的偏移 3；`-4` 正好落在区块边界上，余数为 0，不需要调整。转换后 `x = block * 4 + cell`，且 `0 ≤ cell < 4`。这是正宽度网格的分组办法，不改变 [整数除法与余数](../spec/types.md#integer-quotient-remainder) 的规则。

## 让两种交接记录共用一条匹配臂 {#dispatch-or-pattern}

柜台与自提柜的交接记录都带单号，但柜台记录把单号放在第一项，自提柜放在第二项。它们可以用同一条 `match` 臂处理；已取消的记录有单号，但不属于待交接记录。

把下面的程序保存为练习包的 `src/main.gg`，运行 `gugu run -q --offline`：

```gugu
//! 用一个匹配臂处理两种待交接记录。
use std.io

enum Handoff {
    Counter(int, string),
    Locker(string, int),
    Cancelled(int),
}

fn active_order(record: Handoff) Option[int] {
    match record {
        Handoff::Counter(order, _) | Handoff::Locker(_, order) => Some(order),
        Handoff::Cancelled(_) => None,
    }
}

fn main() {
    let counter = Handoff::Counter(102, "北门")
    let locker = Handoff::Locker("A3", 205)
    let cancelled = Handoff::Cancelled(309)
    io.println("柜台单号: ", active_order(counter))
    io.println("自提柜单号: ", active_order(locker))
    io.println("已取消: ", active_order(cancelled))
}
```

<!-- docs-example: output -->
```text
柜台单号: Some(102)
自提柜单号: Some(205)
已取消: None
```

`Counter(order, _) | Locker(_, order)` 用 `|` 连接两个备选模式。`order` 来自实际匹配的那一侧，两个备选必须绑定同一组名字，且对应类型相同；这里两边都绑定 `order: int`。`_` 忽略地点，不引入名字。取消记录由另一条臂处理，不会因为载荷里同样有整数就匹配前一臂。完整规则见[模式语法](../spec/patterns.md#pattern-syntax)。

## 为可选的分会场累加席位 {#count-seats-with-variadic}

活动总有一个主会场，但不一定开分会场。函数可以把主会场的席位数设为必填参数，把各分会场的席位数留给齐次变参。调用时直接列出席位数，不用为每种会场数量写一个函数。

把下面的程序保存为练习包的 `src/main.gg`，运行 `gugu run -q --offline`：

```gugu
//! 计算主会场和若干分会场的总席位。
use std.io

fn total_seats(main_room: int, ...extra_seats: &[int]) int {
    let total = main_room
    for seats in extra_seats {
        total += seats
    }
    total
}

fn main() {
    io.println("只开主会场: ", total_seats(48))
    io.println("加开一个分会场: ", total_seats(48, 16))
    io.println("加开两个分会场: ", total_seats(48, 16, 8))
}
```

<!-- docs-example: output -->
```text
只开主会场: 48
加开一个分会场: 64
加开两个分会场: 72
```

`...extra_seats: &[int]` 必须位于固定参数之后。函数内的 `extra_seats` 是一个切片，元素按实参顺序排列。只传 `48` 时，切片为空，循环不执行，直接得到主会场的席位数；传入 `48, 16, 8` 时，切片包含 `16` 和 `8`，不包含固定参数 `48`。尾部可以为空，但固定参数不能省略，各尾部实参都必须是 `int`。完整规则见[函数与闭包](../spec/functions.md)。

## 统一两种进制的设备编号 {#normalize-device-numbers}

旧清单用十六进制写设备编号，登记表用十进制。编号的数值范围是 0 到 255：要按来源选择进制，再让 `u8::parse` 同时检查数字拼写和范围。写回清单时统一为不带前缀的小写十六进制。

把下面的程序保存为练习包的 `src/main.gg`，运行 `gugu run -q --offline`：

```gugu
//! 把两种来源的设备编号统一输出为十六进制。
use std.io
use std.math.{ParseIntError}

fn device_number(text: string, radix: uint) Result[(u8, string), ParseIntError] {
    let number = u8::parse(text.trim(), radix)?
    let label = number.format_radix(16)?
    Ok((number, label))
}

fn show(text: string, radix: uint) {
    match device_number(text, radix) {
        Ok((number, label)) => io.println("编号: ", number, " / ", label),
        Err(ParseIntError::InvalidDigit) => io.println("编号含无效数字"),
        Err(ParseIntError::Overflow) => io.println("编号超出 0 到 255"),
        Err(ParseIntError::InvalidRadix) => io.println("进制设置无效"),
    }
}

fn main() {
    show("  Fa\n", 16)
    show("250", 10)
    show("GG", 16)
    show("100", 16)
}
```

<!-- docs-example: output -->
```text
编号: 250 / fa
编号: 250 / fa
编号含无效数字
编号超出 0 到 255
```

`trim()` 在解析前去掉输入两端的空白；`parse` 自身不会忽略空白，也不会从文本猜进制。十六进制的 `Fa` 和十进制的 `250` 都是同一个 `u8` 值，`format_radix(16)` 把它写成 `fa`。`GG` 不是十六进制数字，而十六进制的 `100` 拼写合法、值却是 256，超出了 `u8` 的范围。进制本身若不在 2 到 36 之间则是另一种错误。本例用 `?` 保留错误，用具体变体决定提示，不把输入错误默认为某个设备编号。完整规则见[机器数值与数学](../spec/standard-library.md#machine-math)。

## 按整点划分取件柜开放时段 {#classify-pickup-hours}

取件柜每天 8 点开放、18 点关闭。输入是一天中的整点，合法值为 0 到 23。用相邻的范围模式分档，两个时段可以共用同一个分界值，不会重叠。

把下面的程序保存为练习包的 `src/main.gg`，运行 `gugu run -q --offline`：

```gugu
//! 按整点判断取件柜的开放状态。
use std.io

fn pickup_state(hour: int) string {
    match hour {
        0..8 => "未开放",
        8..18 => "可取件",
        18..24 => "已关闭",
        _ => "小时无效",
    }
}

fn show(hour: int) {
    io.println(hour, " 时: ", pickup_state(hour))
}

fn main() {
    show(-1)
    show(0)
    show(7)
    show(8)
    show(17)
    show(18)
    show(23)
    show(24)
}
```

<!-- docs-example: output -->
```text
-1 时: 小时无效
0 时: 未开放
7 时: 未开放
8 时: 可取件
17 时: 可取件
18 时: 已关闭
23 时: 已关闭
24 时: 小时无效
```

`8..18` 包含 8，不包含 18，所以 17 点仍可取件，18 点已经关闭。同理，`18..24` 包含 23，不包含 24。前面三条只覆盖 0 到 23；`hour` 的类型却是 `int`，因此还需要 `_` 处理负数和过大的小时。完整规则见[模式语法](../spec/patterns.md#pattern-syntax)。

## 下一步

- 值、句柄与所有权：[值、句柄与资源](values-handles.md)
- 协程与 channel：[并发与取消](concurrency.md)
- 依赖与工作区：[包与构建](package-build.md)
