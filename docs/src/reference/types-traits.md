# 类型与 trait 速查

权威定义见[类型系统](../spec/types.md)与[接口、实现与特化](../spec/traits.md)。

## 内置标量

`bool`、`int`/`uint`（指针宽度）、`i8`–`i64`、`u8`–`u64`、`f32`/`f64`、`char`、`byte`。`i128`/`u128` 有平台限制（Windows extern 签名禁止），见[平台与 ABI 参考](../spec/platform-abi.md)。

## 复合类型

- `string`：可变 COW 字符串，句柄类型；`Bytes`/`ByteBuffer` 是字节对应物。
- `(T, U)` 元组、`[T; n]` 数组、`&[T]` 切片、`&T` 引用。
- `struct`、`enum`（标签联合，三种变体：无载荷、元组式、结构体式）、newtype `struct Name(T)`。
- `union`（unsafe 域）、`*T` 原始指针、`MaybeUninit[T]`。

## trait

`trait Show` 规定实现者要提供 `show` 方法。`impl Show for Label` 为 `Label` 实现这个接口；直接写 `impl Label` 则定义类型自己的方法。

```gugu
//! 通过同一个接口创建和显示标签。
use std.io

trait Show {
    fn show(self: &Self) string
}

struct Label {
    text: string
}

impl Show for Label {
    fn show(self: &Self) string = self.text
}

fn render(item: impl Show) string = item.show()

fn make_label(text: string) impl Show = Label { text: text }

fn main() {
    io.println(render(make_label("ready")))
    let item = Label { text: "done" }
    io.println(item.show())
}
```

<!-- docs-example: output -->
```text
ready
done
```

| 写法 | 谁决定具体类型 | 适用场景 |
| --- | --- | --- |
| 参数 `item: impl Show` | 调用者传入满足约束的类型，等价于 `fn render[T: Show](item: T) string` 的参数 | 同一个函数可接受多种实现 |
| 返回 `impl Show` | 函数实现者选定一个具体类型，所有正常返回路径必须一致 | 隐藏返回值的具体类型，只公开接口 |
| 变量 `item: dyn Show` | 赋值时把具体值转成接口对象，调用时动态选择实现 | 需要用同一种类型保存不同实现的值 |

上例中的 `impl Show` 不会自动创建接口对象。把第二个标签的声明改成 `let item: dyn Show = Label { text: "done" }`，输出仍然是 `done`，这次 `item.show()` 通过接口对象调用。

两个参数分别写 `impl Show` 时，类型不必相同；要强制相同，可以写 `fn pair[T: Show](a: T, b: T)`。要给隐藏类型起名可用不透明别名 `type Name = impl Show`。哪些接口可以写成 `dyn`，见[类型系统](../spec/types.md)。

常见接口有 `Eq`、`Ord`、`Hash`、`Print`。循环 `for x in xs` 通过 `IntoIter` 取得迭代器，再通过 `Iter` 的 `next()` 逐项取值。详见[接口、实现与特化](../spec/traits.md)。

## `?` 与 `Result`、`Option`

`?` 要求操作数实现 [`Try`](../spec/traits.md#try)。假设 `let x = value?` 不在 `try` 块内：

| `value` 的类型 | 函数返回类型 | 成功时 | 失败时 |
| --- | --- | --- | --- |
| `Result[T, E]` | `Result[U, E]` | `Ok(v)` 解出 `x = v` | 提前返回 `Err(e)` |
| `Option[T]` | `Option[U]` | `Some(v)` 解出 `x = v` | 提前返回 `None` |

`T` 和 `U` 可以不同，但 `Try::Error` 必须一致，错误类型不会隐式转换。如果包在 `try` 块里，`?` 失败时只退出最内层的 `try` 块；没有 `try` 块才会从当前函数或闭包返回。

只想知道有没有找到分隔符，可以直接写 `line.split_once("=").is_some()`。只想判断解析是否成功，可以用 `int::parse("42", 10).is_ok()`。对应的反向判断是 `is_none()` 和 `is_err()`。这些方法只看最外层，所以对类型为 `Option[Option[int]]` 的 `Some(None)` 调用 `is_some()` 仍返回 `true`。

旧代码如果用 trait 给这些类型扩展了同名方法，点调用会[优先选择固有方法](../spec/functions.md)。要保留原来的自定义判断，例如 `Look` 为 `Option[int]` 实现的 `is_some(self: &Self)`，可以明确写 `Look::is_some(&value)`。

`split_once` 用 `None` 表示找不到分隔符，`int::parse` 则返回带 `ParseIntError` 的 `Result`。下面先用 `ok_or` 把缺少等号转换为字符串错误，便可以用 `?` 取得两段文本。解析数字时，`map_err` 只把错误转换成字符串，成功的整数原样返回。

```gugu
//! 把缺少等号和计数解析失败统一为可显示的错误信息。
use std.io.{println}
use std.math.{ParseIntError}

fn read_count(line: string) Result[int, string] {
    let (key, value) = line.split_once("=").ok_or("缺少等号")?
    if key.trim() != "count" { return Err("未知字段") }
    int::parse(value.trim(), 10).map_err(fn(error: ParseIntError) string = error.message())
}

fn show(line: string) {
    match read_count(line) {
        Ok(n) => println(n),
        Err(message) => println(message),
    }
}

fn main() {
    show("count = 42")
    show("count 42")
    show("count = 茶")
}
```

<!-- docs-example: output -->
```text
42
缺少等号
整数包含无效数字
```

如果只想在缺少等号时拼接原文，可以换成 `ok_or_else(fn() string = f"缺少等号：{line}")`。有匹配时不会调用闭包。

如果确实不需要错误详情，`int::parse("42", 10).ok()` 得到 `Some(42)`，解析失败则得到 `None`。反过来，`err()` 只保留错误，成功时返回 `None`。要把错误报告给调用方时，应保留 `Result`，用 `map_err` 或 `?` 传递错误。

可选参数没有填写，不等于参数解析失败。若 `raw` 是 `Option[string]`，`raw.map(fn(s: string) Result[int, ParseIntError] = int::parse(s, 10)).transpose()` 的类型是 `Result[Option[int], ParseIntError]`。未填写得到 `Ok(None)`，填 `"42"` 得到 `Ok(Some(42))`，填 `"abc"` 则得到 `Err`，可继续用 `?` 传出错误。

只需判断“成功且满足条件”时，可以写 `int::parse("42", 10).is_ok_and(fn(n: int) bool = n > 0)`。解析失败会直接得到 `false`。要检查错误本身则用 `is_err_and`。可选值也能用 `is_some_and` 做判断；想保留值而非只要布尔结果，用 `name.filter(fn(s: string) bool = s.trim().len() > 0)`。空白昵称变成 `None`，有内容的昵称保留原来的空格。

需要一个普通值时，可以给出默认值：`int::parse("no", 10).unwrap_or(7)` 得到 `7`。如果默认值需要计算，用 `unwrap_or_else` 推迟这一步。对 `Option[int]` 可写 `value.unwrap_or_else(fn() int = 7)`；对 `Result[int, string]` 则可以读取错误，如 `value.unwrap_or_else(fn(message: string) int = message.len())`。

回调返回普通值时用 `map`；回调本身也可能失败、希望直接获得它的 `Option` 或 `Result` 时用 `and_then`。例如，昵称字段可能缺失，也可能是空白。下面第一行的 `Some(None)` 区分“提供了字段，但去掉空白后没有内容”和“没提供字段”；第二行的 `None` 把这两种情况合并。第三行的长度按 UTF-8 字节计算。

已有两层 `Option` 或错误类型相同的两层 `Result` 时，用 `flatten()` 合并一层。比如 `Some(Some(None))` 的类型是 `Option[Option[Option[int]]]` 时，合并一次得到 `Some(None)`，再合并一次才是 `None`。若回调返回同类容器，`value.map(f).flatten()` 的结果和 `value.and_then(f)` 相同。

```gugu
//! 将可选字段转换为长度，并保留缺失状态。
use std.io.{println}

fn nickname(value: string) Option[string] {
    let name = value.trim()
    if name.is_empty() { None } else { Some(name) }
}

fn main() {
    let raw = Some("   ")
    println(raw.map(nickname))
    println(raw.and_then(nickname))
    let valid = Some("  茶  ")
    println(valid.and_then(nickname).map(fn(name: string) int = name.len()))
}
```

<!-- docs-example: output -->
```text
Some(None)
None
Some(3)
```

## 布局属性

`#[repr(C)]` C 布局、`#[repr(packed)]` 去填充、`#[repr(transparent)]` 单字段透明、`#[repr(u8)]`（或其它整数 repr）枚举定判别值并关 niche 压缩。size/align 语义见[类型系统](../spec/types.md)。
