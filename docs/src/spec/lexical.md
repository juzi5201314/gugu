# 词法结构

本章规定 Gugu 源文件的词法结构：源编码、空白与续行、注释、属性、标识符、关键字、字面量、记号与词法诊断。短语级产生式与整体文法见[形式语法](syntax.md)，规范排版见[格式化与代码风格](format-style.md)。

源文件是 UTF-8。BOM 必须被拒绝。

## 空白与换行

空格、制表符、换行都是空白。源文件中的 LF 和 CRLF 都表示一次换行；仅切换这两种行尾不改变语句边界。块用 `{` `}`，不靠缩进。规范排版、缩进、行宽和换行输出见[格式化与代码风格](format-style.md)。

语句可以用分号或换行终止。换行结束一条语句，除非该行在词法上未完成。行末记号属于下列集合则必须续行：二元运算符、`(`、`[`、`{`、`,`、`.`、`::`、`..`、`:`、`=`、`=>`、`?`。该规则适用于一切「换行否则结束语句」的上下文，包括 `match` 臂、`let` 右值、调用实参、数组字面量。因此下列各是一条语句：

```text
let xs = [
    1, 2,
]
let y =
    xs[0]
Ok(v) =>
    v
foo()?
    .bar()
```

行末是 `]`、`)`、`}` 时该行已完成。函数返回类型必须与 `)` 写在同一行（`fn f(x: int) int {`；参数表用 `(` 续行时，`) int {` 仍在 `)` 那一行）。实现必须按「未完成则续行」识别，禁止 JavaScript 式自动分号插入。

`;` 显式终止当前声明或语句，可以在同一行分隔多条语句，例如 `let x = 1; println(x);`。用于表达式语句时，分号还会**丢弃表达式的值**，使它不成为块值；没有分号的最后表达式仍是块值。分号不能单独构成空语句。

## 注释

注释的语法由本节规定，注释正文、文档用途和规范排版见[格式化与代码风格](format-style.md)。

- `//` 到行末：普通注释。
- `///` 到行末：文档注释，附着在其后第一个声明上。
- `//!` 到行末：模块级文档，附着在当前文件模块上。
- `/* ... */`：块注释，可嵌套。文档块注释不另设语法。

```gugu
//! 模块级文档。

/// 加一。
///
/// 调用 `inc(1)` 得到 `2`。
fn inc(i: int) int = i + 1

// 普通注释，到行末。
/* 块注释可以
   /* 嵌套 */ 书写。 */
fn zero() int = 0
```

文档注释必须进入 AST。

文件末尾的空白和注释同样属于完整源码，词法分析与缓存恢复不得遗漏这些输入，源码位置必须引用原始字节区间。

## 属性

```gugu
#[inline]
#[must_use]
pub fn bar() string = "bar"

#[repr(C, align(8))]
#[derive(Clone, Eq)]
struct Point { x: int, y: int }

#[cfg(all(not(test), os = "linux"))]
fn linux_only() {}
```

- `#[]` 附着在其后的声明或表达式上。记号是 `#` 后接 `[...]`。
- `#![...]` 附着在当前模块上。
- 属性在配对的 `]` 处结束；字符串或注释中的 `]` 不会提前结束属性。缺少配对的 `]` 时报告属性括号未闭合。
- 未知属性必须报错，禁止静默忽略。
- 语言内建属性：
  - 优化：`inline`、`cold`
  - 布局：`repr(C)`、`repr(u8)`、`repr(u16)`、`repr(u32)`、`repr(u64)`、`repr(packed)`、`repr(transparent)`、`repr(align(N))`（`N` comptime 二的幂）
  - `derive(...)`：只允许 `Clone`、`Eq`、`Ord`、`Hash`、`StableHash`、`StableOrd`、`Print`。其它名字按非法属性参数报错。不是插件机制。
  - 条件编译：`cfg(...)`，见下
  - 诊断：`must_use`、`allow(lint)`、`warn(lint)`、`deny(lint)`、`forbid(lint)`
  - 编译期：`comptime(expansion_limit = N)`，见[编译期执行](comptime.md)
  - 测试：`test`、`should_panic`、`ignore`（见 [测试](testing.md)）
  - 存储：`coroutine_local`、`os_thread_local`
  - 调用点：`track_caller`、`ffi(bridge)`、`ffi(dirty_cpu)`
  - FFI：`ffi(leaf)`、`ffi(dirty_cpu)`
  - 链接：`export_name = "..."`、`link_name = "..."`、`link_section = "..."`、`used`、`naked`

`E0014` 指向未知属性名。若拼写与一个且仅一个内建属性名相差一次编辑（规则同下），可提示该属性名；不会从 lint 名或可派生的 trait 中猜测。例如 `#[dervie(Clone)]` 可提示 `derive`，但 `#[cfi]` 同时接近 `cfg` 和 `ffi`，不提示任意一方。

`derive` 和 lint 列表中的未知名称报 `E0015`，位置仍指向原来的名字。例如 `#[derive(Clnoe)]` 可提示 `Clone`，`#[allow(unuesd)]` 可提示 `unused`。只在相应列表允许的名称中查找，输入和候选都至少有三个字符，并且只差一次插入、删除、替换或相邻交换。候选不唯一或已写在同一列表里时不提示。提示不会使错误的属性生效。

### `cfg`

`#[cfg(谓词)]` 使该项或表达式在谓词为假时**不存在**（不参与类型检查、不 codegen）。与 `comptime` 条件和 `comptime source` 不同：被裁掉的一侧不必在当前目标上成立。

谓词：

| 谓词 | 为真当 |
|------|--------|
| `os = "linux"` / `os = "windows"` | 目标 OS；合法目标组合见[平台与 ABI 参考](platform-abi.md) |
| `arch = "x86_64"` | 目标架构；合法目标组合见[平台与 ABI 参考](platform-abi.md) |
| `feature = "name"` | 当前 package 在本解析域启用了 feature，见[包、依赖与构建模型](packages-builds.md) |
| `test` | test target/harness，见[测试](testing.md) |
| `bench` | bench target/harness |
| build.gg 注册的 `name` / `name = "value"` | 当前 package 的 build 输出包含该自定义 cfg |
| `not(P)` | P 为假 |
| `all(P, Q, ...)` | 全部为真 |
| `any(P, Q, ...)` | 至少一个为真 |

`cfg`、`not`、`all` 和 `any` 括号中不能省略谓词。空组报 `E0015`，位置是该组的左圆括号。例如 `#[cfg(all(true, any()))]` 指向 `any` 后的 `(`，即使组内只有注释也如此。

未知谓词、未定义 feature 或未由 build.gg 注册的自定义 cfg 是编译错误。`os` 与 `arch` 是本版本仅有的内建平台键；模块级 `#![cfg(...)]` 使整个文件在该 target 上不存在。语言没有 `cfg(debug)`、`cfg(release)`、`cfg(strip)`、`cfg(race)` 或 `cfg(coverage)`。

### 诊断

诊断分：**错误**（必须修）与 **lint**。lint 四级，从松到紧：

| 级 | 属性 | 效果 |
|----|------|------|
| allow | `#[allow(name)]` | 不报 |
| warn | `#[warn(name)]` | 警告，仍产出镜像 |
| deny | `#[deny(name)]` | 升为错误，阻止镜像 |
| forbid | `#[forbid(name)]` | 同 deny，且不能再用 `allow`、`warn` 或 `deny` 覆盖 |

未写属性时用该 lint 的默认级。外层 `forbid` 覆盖内层任何降级，内层再写 `allow` 是编译错误。`deny` 可被内层 `allow`。未知 lint 名是编译错误。

该禁止降级检查作用于模块、声明和表达式的词法嵌套范围，不会泄漏到兄弟声明。`cfg` 已删除的节点不参与 lint 级别的继承或降级检查；已通过词法、语法校验的 inactive 子树不会重新进入诊断级别分析。

形参声明也有独立的 lint 作用域。例如 `fn f(#[allow(unused)] x: int, y: int) {}` 只允许 `x` 未使用，`y` 仍按外层级别检查。形参上的属性覆盖整个解构模式，不影响兄弟形参或函数体；方法接收者、变参和闭包形参也遵循这条规则。外层 `forbid` 禁止被启用的形参属性降低，即使该形参已被读取。

诊断 `E0040` 指出实际写下的级别和与 `forbid` 冲突的 lint。同一声明上的冲突也适用，不取决于属性的书写顺序。例如外层为 `#![forbid(unused)]`，内层写 `#[deny(unused, missing_docs)]`，诊断只指出 `deny` 与 `forbid(unused)` 的冲突，不把 `missing_docs` 算作冲突项。

lint 级别只由 `allow`、`warn`、`deny`、`forbid` 的参数列表决定。`#[used]` 等无参数属性和 `repr` 等其它属性不形成 lint 作用域，也不能被当作 lint 参数列表读取。

例如文件开头的 `#![deny(unused)]` 同样约束带 `///` 文档的函数参数、函数体内的局部绑定以及其中生成的语句。文档注释不重置诊断级别。

语言与风格 lint：

| 名字 | 默认 | 何时 |
|------|------|------|
| `large_copy` | warn | 按值传递超过 64 字节的位结构体，见 [传递](passing.md) |
| `unused_must_use` | warn | 丢掉带 `#[must_use]` 的值。`expr;` 仍告。只有 `_ = expr`，或绑定到之后确实被读取的具名变量，才算处理过 |
| `unused` | warn | 绑定、参数、`use` 引入的名字从未被读。`_` 与 `_` 开头的名字不告 |
| `dead_code` | warn | 模块私有的 `fn` / `static` / 类型从未被引用（测试构建里 `#[test]` 项不算 dead） |
| `non_snake_case` | warn | 函数、方法、参数、局部绑定、字段或模块不符合 `snake_case` |
| `non_upper_camel_case` | warn | 类型、trait、枚举或枚举变体不符合 `UpperCamelCase` |
| `non_screaming_case` | warn | `const` 或 `static` 不符合 `SCREAMING_SNAKE_CASE` |
| `bad_initialism` | warn | initialism 在同一名称中大小写不一致 |
| `missing_docs` | warn | 模块缺少 `//!` 文档或对外可见的声明缺少 `///` 文档 |
| `long_line` | warn | 可拆分的代码行超过 100 列，或独立注释行超过 80 列 |
| `use_order` | warn | `use` 区域不符合规范排序 |

只声明签名、没有函数体的方法不接收实参。其参数不触发 `unused` 或 `unused_must_use`，包括 `_` 和解构参数；参数名的命名规范照常检查。trait 默认方法和具体实现有函数体，仍要处理收到的必用值。

`unused` 按解析后的绑定身份统计读取：同名遮蔽互不抵消；单纯赋值不算读取，复合赋值、闭包捕获读取及显式 `_ = name` 算读取。导入逐个名字诊断，类型位置和方法选择中使用的 trait 也算引用；隐式预导入与 `pub use` 再导出不报未使用。显式泛型调用 `f::[T](...)` 与 `async f::[T](...)` 既引用了 `f`，也引用了显式实参中的名字，包括只在这里使用的类型导入和 comptime 常量。`cfg` 删除的代码不贡献引用，也不产生这些诊断。

函数块内的 `static` 按静态变量的命名规则检查。`unused` 和 `non_screaming_case` 都只标出声明的名字，不标出 `static` 关键字、前置属性、类型或初始化器。

变参的 `unused` 和 `non_snake_case` 只标出参数名。例如 `#[cfg(true)] ...BadName: &[int]` 的诊断指向 `BadName`，不包括属性、`...` 或类型。异构类型参数包也遵循这一定位规则。

只写在被 `cfg` 删除的形参类型、解构模式或 `match`、`select` 分支模式中的名字，不算对导入或私有声明的引用。例如 `fn f(#[cfg(false)] x: Marker) {}` 不能使只在这里出现的私有类型 `Marker` 免于 `dead_code`。

`comptime source` 中对私有声明或导入的引用也计入 `dead_code` 和 `unused`。例如只有生成模块项的脚本调用 `helper()`，也算用到了 `helper`。脚本中同名的局部绑定、被 `cfg` 删除的脚本和被删除的语句不算这种引用。生成出来的代码按自己的作用域单独统计。

`defer` 和 `defer ret` 的清理块可能从不同路径执行。`unused`、局部命名和 `unused_must_use` 对同一个源码绑定或丢弃位置各报告一次，不按退出路径重复报告。不同位置的同名绑定分别检查；一个未读且命名不规范的绑定仍然可以产生两种 lint。

派生实现与源码宏生成的代码同样参与 lint。生成代码中的绑定与引用保留各自源文件和展开身份，不与宿主源码中相同字节偏移的名字混合统计；诊断定位生成源码，并通过展开记录追溯调用处。lint 级别继承展开调用处，再应用生成代码自身的词法属性；继承的 `forbid` 不能被生成代码降低。

即使生成的代码本身没有触发该 lint，启用的片段中写下覆盖调用处 `forbid` 的属性也会报 `E0040`。这条规则沿多层源码宏调用逐层继承。诊断指向最外层调用，附注给出生成属性的位置。生成片段自身与调用处同时禁止的名称合并在同一条冲突诊断中。

例如，两个项片段分别生成 `fn used_a() {}` 和 `fn lost_b() {}` 时，只调用 `used_a()`，则 `dead_code` 只标记 `lost_b`。两个函数名在各自片段中的字节范围相同，不因此共享读取记录或诊断级别。

空结构体以及经 `cfg` 裁剪后不剩有效字段的结构体，派生 `Clone`、`Eq`、`Ord`、`Hash`、`Print` 时不会仅因生成方法无需读取字段而触发 `unused`。手写方法和源码宏生成的普通方法仍检查未读参数。

`unused`、`dead_code`、`non_snake_case`、`non_upper_camel_case`、`non_screaming_case` 分别使用稳定代码 `E0064`–`E0068`，遵循同一套词法 lint 级别；升为错误后不得产生可执行镜像。`dead_code` 不诊断入口函数、公开项或显式登记的测试、基准、导出及 `#[used]` 根。编译器为带显式返回类型的 `main` 或内建测试、基准入口生成的适配函数也不报 `dead_code`。用户声明和源码宏生成的普通私有函数仍按引用情况检查。

`#[must_use]` 可标在函数、方法、结构体、枚举、newtype 上。标在类型上：该类型的值被丢掉就告。标在函数上：返回值被丢掉就告。`Result` 与 `Option` 必须带。

函数和方法上的 `#[must_use]` 约束本次调用的返回值，不约束函数值本身。按调用实际选中的定义和对应 trait 成员检查，不按源码中的同名路径判断。`let _ = expr` 不等于显式丢弃语句 `_ = expr`；把返回值交给从未读取的简单局部绑定也会告警。返回类型和调用目标都要求使用时，同一处只告警一次。

风格 lint 的完整命名规则、注释要求和 `gugu fmt --check` 行为见[格式化与代码风格](format-style.md)。

### `track_caller`

标在 `fn` 上。`std.src.caller()` 返回调用链上**最近一个带 `#[track_caller]` 的函数的调用者**的源位置。

例：`panic` 必须带此属性。用户写 `panic("x")` 时，`panic` 体内的 `caller()` 得到 `panic("x")` 这一行，而不是 `panic` 定义里的行。若 `foo` 也带 `#[track_caller]` 且体内直接调用 `panic`，则 `caller()` 再往外走到 `foo` 的调用者。`std.process.exit` 同样必须带此属性。

`std.src.file()` / `line()` / `column()` 始终是**该调用表达式在源文件里的物理位置**（1 基；`column` 按该行的 Unicode 标量计），不受 `track_caller` 影响。这些查询按名称解析后的 `std.src` 项识别：直接路径、模块别名和项别名等价，包括常量初始化和源码宏中的早期求值；被本地绑定遮蔽的同名调用不是源位置查询。同名局部值的读取也按局部绑定处理，不继承被遮蔽项的编译期能力限制。`caller()` 的执行域限制也不随导入形式改变。

`caller()` 的返回类型是 `std.src.Location`：

```text
struct Location {
    pub file: string
    pub line: int
    pub column: int
}

fn caller() Location
```

`file` 是与 `std.src.file()` 同一约定的逻辑路径，`line`/`column` 同为 1 基。在普通（非 `track_caller`）函数体内，`caller()` 折叠为该调用表达式自身的 `Location`——最近的 `track_caller` 边界就是 `caller()` 自身。对 `track_caller` 函数取址或经 fn 指针调用是错误：`track_caller` 只在直接调用上有定义。具名函数、显式泛型调用以及静态选定目标的点调用和 `::` 方法调用均可直接传递位置。单独保存 `f::[T]` 或先通过条件表达式选出函数再调用都不算直接调用。需要隐藏位置实参的方法也不能放入 `dyn` 的方法表，或用于调用点未预备位置的泛型派发、隐式运算符调用。

`Location` 可以绑定到局部变量后读取字段；`track_caller` 不改变函数显式参数、局部变量及其字段的普通访问语义。多层 `track_caller` 直接调用继续传递最外层调用者的位置，而体内的 `file()` / `line()` / `column()` 仍报告各自表达式的物理位置。

若调用链最终触发 panic，报告和捕获值都使用这同一个完整位置，包括逻辑文件路径及其 1 基行列；显式实参不占用位置的字段。

## 标识符

从 ASCII 字母或 `_` 开始，后接 ASCII 字母、数字、`_`。区分大小写。

禁止 Unicode 字母当标识符（避免同形字与规范化问题）。字符串与注释可含任意 Unicode。

## 关键字

`as` `align_of` `asm` `async` `break` `chan` `comptime` `const` `continue` `defer` `dyn` `else` `enum` `extern` `false` `fn` `for` `global_asm` `if` `impl` `in` `let` `loop` `match` `offset_of` `pub` `return` `select` `size_of` `static` `struct` `trait` `true` `try` `type` `type_id` `type_id_count` `union` `unsafe` `use` `while` `yield`
`source` 不是全局保留关键字；只有紧跟 `comptime` 且后接脚本块时，才按 `comptime source`
语法识别。在普通绑定中，`let source = ...` 合法。
`self` 在 `impl` / trait 方法里按关键字处理。`Self` 只在 `impl` / `trait` 里表示当前类型，别处可当普通标识符。

`type_id` / `type_id_count` / `size_of` / `align_of` / `offset_of` / `chan` 用作关键字构造器，见 [类型](types.md)。

`mut` / `var` 不是关键字（绑定默认可变）。`ret` 只在 `defer ret` 里是修饰符。

`as` 只用于 `use` 别名（`use std.io as io2`、`use std.io.{print as p}`）。禁止 `x as T` 这种转换写法；标量转换见 [类型系统](types.md)。

`_` 不是关键字，但不能当值读。它只出现在绑定、参数、模式里，表示丢弃；同一作用域可以出现多次 `_`。

## 字面量

### 整数

- 十进制 `42`，十六进制 `0xFF`，二进制 `0b1010`，八进制 `0o755`
- `_` 分隔：`1_000_000`
- 无后缀。无约束时默认 `int`。超出目标类型范围必须报错。负号在词法上仍不是字面量的一部分；类型检查只对**直接**应用一元 `-` 的整数字面量按负值做范围检查，因此 `-9223372036854775808` 可表示 `int` 最小值。`0 - 9223372036854775808` 中的字面量不是一元负号操作数，仍按正 `int` 字面量检查并超出范围。
- 范围检查包含两端。`u128` 的十进制字面量 `340282366920938463463374607431768211455` 合法，再大 1 即超出范围。
- 禁止前导 `0` 表示八进制。

### 浮点

- `0.0`、`3.14`、`1e-9`
- 无约束时默认 `float`（binary64）
- **禁止** `.5` 与 `5.`，必须写 `0.5` / `5.0`（否则与元组字段 `.0` 冲突）
- 成员访问 `.` 后的数字按元组字段索引词法化，不与后续 `.数字` 合并成浮点：`t.0.1` 是 `(t.0).1` 的链式字段访问。

### 布尔

`true`、`false`。与整数之间无隐式转换。

### 字符

`'A'`、`'\n'`、`'\u{1F600}'`。必须恰好一个 Unicode 标量，类型 `char`。

### 字符串与字节

| 形式 | 含义 |
|------|------|
| `"..."` | `string`，有转义，**无**插值 |
| `f"..."` | `string`，有转义，有插值 `{expr}`；字面花括号写成 `{{` `}}` |
| `raw"..."` | `string`，无插值；只认 `\\` 与 `\"`，其余字符原样 |
| `raw"""..."""` | 同 `raw`，可跨行，可含单个 `"` |
| `b"..."` | `[byte; N]`（`N` 为转义解码后的字节数），有转义，无插值。字面量本身不是 place，不能直接当 `&[byte]` 用；绑定后 `&bytes` 的类型 `&[byte; N]` 按数组引用强制成 `&[byte]` |
| `b'x'` | `byte`。必须恰好一个字节（转义后） |
| `c"..."` | 静态、不可变、以 `0` 结尾的字节序列；类型 `*byte`。禁止内含 `0` 字节。不是 `string`，不校验 UTF-8 |

普通字符串转义：`\\` `\"` `\n` `\r` `\t` `\0` `\u{HEX}`。

`b"..."` / `b'x'` / `c"..."` 额外允许 `\xHH`（恰好两位数的十六进制，一个字节）。`b"..."` 与 `c"..."` 里 `\u{HEX}` 按 UTF-8 编码进字节；编码后若 `c"..."` 出现内含 `0` 则编译错误。`b'x'` 不允许 `\u{HEX}` 解码成多字节。

`raw"..."` 不得含未转义换行；跨行必须用 `raw"""..."""`。没有 `br"..."` / `cr"..."`。

`f"..."` 的 `{` `}` 里是完整表达式；表达式后可以写一个冒号和 Rust 风格静态格式说明，例如 `f"{id:08x}"`、`f"{value:?}"`、`f"{ratio:.digits$e}"`。格式码在编译期选择 `Print` / `Debug` / 进制或指数格式 trait；width 与 precision 的 `name$` 必须引用当前作用域的 `int` 绑定。表达式里的括号、方括号、花括号按嵌套配对；未配对且不属于格式说明的 `}` 结束插值。禁止在插值表达式里再写 `f"..."`。完整格式规则见[标准库 · 静态格式化](standard-library.md#static-formatting)。

插值字符串可以出现在用分号分隔语句的单行函数体或嵌套块中。字符串内的插值与字面花括号只参与字符串自身的配对，不会终止外层代码块；在这些位置与多行函数体遵循相同规则。

格式说明只由插值表达式顶层的单个 `:` 引入；`::` 仍按最长匹配作为表达式记号。因此 `f"{id::[7]()}"`、`f"{Type::method()}"` 与带格式说明的 `f"{id::[15]():04x}"` 均遵循普通表达式的路径和显式泛型实参规则。

格式计数的 `name$` 是对绑定值的实际读取，参与与插值表达式相同的确定初始化和闭包/async 捕获分析；只在格式说明中使用的名字也不能绕过这些规则。固定 width/precision 必须处于非负 `int` 范围；动态负值仍按静态格式化规则在运行时 panic。

类型为 `!` 的插值表达式仍按顺序求值，但不要求格式 trait，也不读取该插值的动态计数；`return` 或 panic 保持原有控制流，不产生待格式化的值。

### 数组与元组

- 数组：`[1, 2, 3]`；重复 `[x; N]`（`N` 必须 comptime）
- 元组：`(1, "a")`；`()` 是 unit；单元素必须 `(x,)`

各字面量形式在同一文件中的书写示例：

```gugu
fn literals() {
    let decimal = 1_000_000
    let hex = 0xFF
    let binary = 0b1010
    let octal = 0o755
    let ratio = 3.14
    let tiny = 1e-9
    let flag = true
    let glyph = 'A'
    let emoji = '\u{1F600}'
    let escaped = "hi\n"
    let cooked = f"hello {glyph} and {decimal:08x}"
    let raw_text = raw"plain"
    let bytes = b"xy\x00"
    let one = b'x'
    let c_string = c"ok"
    let array = [1, 2, 3]
    let repeated = [7; 8]
    let pair = (1, "a")
    _ = decimal
    _ = hex
    _ = binary
    _ = octal
    _ = ratio
    _ = tiny
    _ = flag
    _ = glyph
    _ = emoji
    _ = escaped
    _ = cooked
    _ = raw_text
    _ = bytes
    _ = one
    _ = c_string
    _ = array
    _ = repeated
    _ = pair
}
```

## 记号

`( ) { } [ ]` `.` `,` `:` `;` `=` `==` `!=` `<` `>` `<=` `>=`

`+` `-` `*` `/` `%` `+=` `-=` `*=` `/=` `%=`

`&&` `||` `!` `~`

`&` `|` `^` `<<` `>>` `&=` `|=` `^=` `<<=` `>>=`

`#` `...` `=>` `?` `::` `..`

列表、参数、泛型实参、枚举变体实参允许尾逗号。

记号按最长匹配：从当前字符起，在上列记号里取能匹配的最长者。空白隔开记号，本身不是记号。因此 `&&`、`||`、`..`、`::`、`!=`、`+=` 等由多个运算符字符组成的记号，中间不能有空白。这是空白影响分词的地方：不是「缩进有意义」，而是最长匹配需要空白才能把相邻运算符字符拆开。

`&` 一元（类型或表达式里取引用）与二元（按位与）靠上下文区分。`&&` 是一个记号，只表示短路逻辑与，**禁止**把 `&&x` 解析成双重引用。引用的引用写成 `&(&T)`；取双重引用写成 `&(&x)` 或 `& &x`（两个一元 `&` 之间有空白，否则最长匹配得到 `&&`）。`a && b` 是逻辑与；`a & &b` 是按位与，右操作数是 `&b`。`||` 与两个 `|` 同理。

`!` 在**类型位置**是 never 类型；在表达式里是一元逻辑非。`!=` 是一个记号，不会拆成 `!` 与 `=`。类型位置是一切书写类型的语法位置：`:` 之后（绑定、参数、字段）、函数 `()` 之后的返回类型、`fn(...)` 的参数与返回、泛型实参、`&` / `*` / `dyn` 的操作数、`impl ... for` 的类型、数组与元组类型。不包括 `use ... as` 别名（`as` 只引入名字，从不引入类型）。`fn abort() ! { ... }` 的 `!` 是返回类型。

`~` 只在表达式里出现，是整数的按位取反，不是逻辑非。

## 分词确定性与错误

词法分析从左到右进行。当前位置若能匹配多个记号，取最长记号；长度相同则只有一个合法记号，否则是词法错误。字符串、字符和注释内部使用各自的转义规则，不重新应用普通记号的最长匹配。

数字记号中不能出现两个基数前缀、两个小数点或两个指数标记；下划线只能出现在两个数字之间，不能出现在记号首尾或基数前缀之后。整数和浮点记号后直接出现 ASCII 字母或数字是词法错误，不会拆成数字加标识符。负号、正号都不是数字字面量的一部分。

普通字符串、插值字符串、raw 字符串、字节字符串和 C 字符串必须在同一文件中闭合；未知转义、非法 Unicode 标量、非法 UTF-8、C 字符串中的内嵌零字节以及字节字符编码超过一个字节都是编译错误。插值中的表达式必须完整闭合，插值结束后恢复外层字符串扫描。

圆括号和方括号内部的换行只作为空白；花括号内部若当前块语句、字段、枚举变体、match/select 臂已经完整，换行可以按[形式语法](syntax.md)产生 `terminator` 或相应 separator，否则仍是空白。块内上一项已经完成且下一记号能开始新语句时，换行产生 `terminator`。分号也可以产生 `terminator`，不要求其后立即换行；它不能代替字段、枚举变体或 match/select 臂的 separator。

列表元素或表达式前的属性不会改变外层括号的换行规则。例如在调用的 `#[cfg(true)] 19` 后换行接 `+ 23`，仍是一个实参；离开调用括号后，按所在块的语句边界处理换行。

关键字在词法阶段与标识符区分。`self` 只有在方法参数和方法体对应的特殊位置使用；`Self` 只有在 trait/impl 类型上下文代表当前类型。其它位置出现保留关键字、孤立 `_` 值或不允许的记号均为编译错误。

## 属性适用位置与冲突 {#attribute-placement-conflicts}

属性只能用在下列位置；其它附着位置是编译错误：

| 属性 | 允许附着于 |
|------|------------|
| `inline`、`cold`、`track_caller` | 有函数体的函数或方法 |
| `repr(...)` | 结构体、newtype、枚举、union；具体组合按[类型系统](types.md) |
| `derive(...)` | 结构体、newtype、枚举 |
| `cfg(...)` | 模块、声明、字段、枚举变体、match/select 臂、块内语句或列表元素 |
| `must_use` | 函数、方法、结构体、newtype、枚举 |
| `allow`、`warn`、`deny`、`forbid` | 模块、声明、表达式 |
| `test`、`should_panic`、`ignore` | 具名函数；`should_panic`/`ignore` 必须同时有 `test` |
| `bench` | 具名函数；只由内建 benchmark harness 收集 |
| `comptime(expansion_limit = N)` | 模块或 `comptime source` 位置 |
| `coroutine_local`、`os_thread_local` | `static`，且二者互斥 |
| `export_name`、`link_name`、`link_section`、`used`、`naked` | [unsafe 与 intrinsic](unsafe.md)规定的函数、static 或汇编项 |
| `ffi(leaf[, stack = N])` | 无函数体的 `extern "C"` 导入项或 `#[naked] unsafe extern "C" fn` |
| `ffi(bridge)` | 直接调用导入 `extern "C"` 函数的表达式 |
| `ffi(dirty_cpu)` | 无函数体的 `extern "C"` 导入项、带函数体的 `unsafe extern "C" fn` 或直接 C 调用表达式 |

同一属性重复出现必须语义一致；重复但参数不同、互斥 repr、两个存储属性、`inline` 与 `cold` 同时出现、`test` 与 `bench` 同时出现，或 test/bench 与 `extern`/`naked`/`unsafe fn` 冲突，都是编译错误。`ffi(leaf)` 附着在非 extern 导入且非 naked C 函数、`stack` 不是非负整数常量或重复指定不一致、`ffi(bridge)`/`ffi(dirty_cpu)` 附着在非许可位置、两者出现在同一调用点、带函数体的 `ffi(dirty_cpu)` 缺少 `unsafe extern "C"` 或包含 managed operation，都是编译错误。`naked` 与 `ffi(dirty_cpu)` 同时出现是冗余属性并报错；`cfg` 可以重复，效果是所有谓词的逻辑与；lint 属性按从外到内的作用域覆盖规则合并。
`comptime(expansion_limit = N)` 的 `N` 必须是正的 comptime `int`，只控制源码宏展开深度；模块属性设置该模块的预算上限，附着在源码宏位置的属性设置该展开子树的预算。局部请求不能超过 compiler profile 的全局硬上限；同一作用域重复指定不同值是编译错误。

`cfg(false)` 的节点在解析后、名称解析前删除。它只允许附着于删除后语法仍完整的序列成员；不能删除调用目标、赋值右侧、函数唯一返回类型或其它单一必需表达式。被删除节点的名称、类型和属性参数不再检查，但其外层记号必须已经能成功解析。

## 诊断输出契约

编译错误和升为错误的 lint 必须使编译器返回非零状态且不得留下可执行镜像。警告不改变返回值或程序语义。诊断至少包含级别、稳定的诊断名字、主消息、主源范围；涉及重名、impl 重叠、类型来源或属性覆盖时还必须标出相关的次级范围。行列号按 1 基计算，列号基于该行的 Unicode 标量计（非字节偏移）；实现可以利用全 ASCII 行的字节偏移直接得到相同标量列数。Span 端点必须落在 UTF-8 字符边界上。

同一输入的诊断顺序必须确定：先按规范化文件路径、主范围起始位置、错误优先于警告、诊断名字排序。并行解析、单态化或测试收集不能改变顺序。UTF-8 文本输出写到 stderr；实现可以另提供机器可读格式，但不能以机器格式替代规范文本中的物理源位置。文本布局（源码片段、插入符、缩进与颜色）是展示细节，不是稳定接口；它不能替代本节要求的级别、诊断名字、消息与主源范围。

解析恢复可以继续报告后续错误，但不得把一个已知语法错误产生的占位节点当作有效程序进入 codegen。实现可以限制单次报告数量，达到上限时必须明确说明仍有诊断被省略。

词法诊断使用稳定代码 `E0009`–`E0019`：未闭合字面量或属性括号、未闭合块注释、非法转义、非法数字、非法记号、未知属性、非法属性参数、非法 Unicode scalar、C 字符串内嵌 0、非法字节字符、非法 f-string 格式说明。它们与源码快照诊断 `E0001`–`E0008` 一起按本节顺序排序。按值传递超过 64 字节的位结构体使用 `E0056`（lint `large_copy`，默认 warn）。

源码快照与 bootstrap 结构诊断使用稳定代码 `E0001`–`E0008`：`E0001` 源文件无法读取、`E0002` 缺少可执行入口、`E0003` bootstrap 无法识别源码结构（例如 target 源码树中的符号链接）、`E0004` 非法 UTF-8、`E0005` 源文件含 BOM、`E0006` 非法逻辑路径、`E0007` span 越界、`E0008` 源文件过大。
