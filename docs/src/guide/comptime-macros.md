# comptime 与宏

如果只想在编译时算出一个值，用 `comptime`。如果需要生成新的声明或表达式，用 `comptime source`。下面三个例子可以分别放进 `src/main.gg`，用 `gugu run -q` 查看输出。

## 值 comptime

下面用两行、每行三个像素的尺寸确定数组长度，再把每个像素设为全亮。`comptime { ... }` 要求编译器算出整个块的值，算不出来就报错。模块常量 `MASK` 的初始化也必须在编译期完成，不需要再写一层 `comptime`。

```gugu
//! 用常量确定数组长度和像素初值。
use std.io

fn mask() byte {
    let bits = ~0
    bits
}

const COUNT = comptime {
    let rows = 2
    rows * 3
}
const MASK = mask()

fn main() {
    let pixels: [byte; COUNT] = [MASK; COUNT]
    io.println("len=", pixels.len(), ", first=", pixels[0])
    io.println("byte=", mask(), ", int=", ~int(0))
}
```

<!-- docs-example: output -->
```text
len=6, first=255
byte=255, int=-1
```

为什么两次按位取反得到不同的数？`mask` 的返回类型要求 `bits` 是 `byte`，所以 `~0` 把八个位全部置为 1，得到 255。最后一行显式把 0 转成有符号的 `int`，取反得到 -1。

形参也可以标 `comptime`，例如 `fn repeat[T](comptime n: int, x: T)` 要求调用者给出编译期已知的 `n`。完整规则见[编译期执行](../spec/comptime.md)。

## 早期与 late comptime

**早期不等于在类型检查前算完。** 上例中，数组类型 `[byte; COUNT]` 需要长度，编译器会按需提前求出 `COUNT`。普通早期常量 `MASK` 则要等表达式的类型确定后再求值，不能先把 `~0` 按 `int` 算成 -1。

类型名在早期就能取得，但类型总数 `type_id_count()` 和编号 `type_id[int]().as_int()` 要等本次编译的具体类型集合确定后才能算出，这就是 **late comptime**。编号可能随重新编译而改变，所以这里只检查它是否在有效范围内：

```gugu
//! 判断类型编号是否在本次编译的范围内。
use std.io

const NAME = type_id[int]().name()
const TYPES = type_id_count()
const INDEX = type_id[int]().as_int()

fn main() {
    io.println(NAME, ": ", 0 <= INDEX && INDEX < TYPES)
}
```

<!-- docs-example: output -->
```text
int: true
```

试着把第一个例子的 `COUNT` 定义改成 `const COUNT = type_id_count()`。编译器会在数组长度和重复次数处报告 `E0054`：这两处都必须提前知道长度，而把 late 值存进 `const` 并不会让它变成早期值。详见[早期与 late comptime](../spec/comptime.md#early-and-late-comptime)。

## 源码宏

下面两个 `comptime source` 块出现在不同的位置。第一个用 `parse_items` 生成函数声明，第二个用 `parse_source` 生成表达式。展开后，`main` 就可以像使用手写代码那样调用 `helper()`、读取 `value`：

```gugu
//! 先生成一个函数，再生成一个表达式。
use std.io

comptime source {
    std.syntax.parse_items("fn helper() int { 7 }")
}

fn main() {
    let value = comptime source {
        std.syntax.parse_source("1 + 2")
    }
    if helper() + value != 10 {
        panic("expand")
    }
    io.println(helper(), " + ", value, " = ", helper() + value)
}
```

<!-- docs-example: output -->
```text
7 + 3 = 10
```

源码宏也能出现在类型和模式位置。要把最大展开深度改为 64，可以在文件开头写 `#![comptime(expansion_limit = 64)]`。展开循环报 `E0048`，超过展开预算报 `E0049`。编译器会把生成代码中的诊断指回宏调用处；展开 API 见[标准库 · std.syntax](../spec/standard-library.md)。

## 常见坑

- comptime 函数用定义处的词法作用域，读不到调用者的局部绑定。
- `return`/`break`/`?` 立即离开当前求值上下文；未求值的兄弟操作数不执行。
- 缓存命中必须得到与求值相同的值——comptime 结果依赖的外部输入要在编译配置里登记，否则指纹失效规则见[包、依赖与构建模型](../spec/packages-builds.md)。
