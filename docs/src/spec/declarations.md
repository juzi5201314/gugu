# 声明与模块

本章规定模块树、可见性、`use` 与各项声明的形式，以及名称解析与初始化顺序。类型层面的声明规则见[类型系统](types.md)，trait 与 impl 见[接口、实现与特化](traits.md)。

## 模块

一个 `.gg` 文件是一个模块，模块名是去掉最后一个 `.gg` 的文件名。模块冲突检查也只去掉这一次后缀，不会把 `foo.gg.gg` 视为 `foo/mod.gg` 的文件形式。

点分路径对应 target 源码根下的目录：`foo.io` → `foo/io.gg`，若存在目录 `foo/io/` 则入口文件是 `foo/io/mod.gg`。文件系统就是模块树，不另写 `mod foo;`。同一路径上 `foo.gg` 与 `foo/mod.gg` 同时存在是编译错误。

一个由 `gugu.toml` 描述的目录是 **package 根**；package 可以有多个 target，每个 target 有独立入口和源码根，见[包、依赖与构建模型](packages-builds.md)。`pub` 跨当前 target 的模块可见，并可作为 lib 的 package API；不另设 `pub(package)`。

项目工具从清单选择 target 入口，再由底层编译器从该入口收集闭世界。外部 package 只通过清单中的直接依赖别名进入 `use` 路径；传递依赖不可见。`std` 是编译器提供的保留 package，用户清单、依赖别名和源树都不能定义 `std`。测试 target 不调用用户 main，见[测试](testing.md)。
不同锁定 package 中的同名模块仍属于各自包的作用域；使用依赖别名导入时不会把它们合并。

模块顶层只允许：`use`、`fn`、`struct`、`enum`、`union`、`trait`、`impl`、`const`、`type`、`static`、`extern`、`global_asm` 声明。禁止模块级 `let`。具名 `fn` 不能写在函数体里（嵌套可调用物用闭包）。

## 可见性

默认模块私有。`pub` 可被其他模块 `use`。结构体字段默认私有，公开字段写 `pub x: int`。枚举的元组变体载荷不单独声明可见性；变体可访问时，其载荷可用于构造与模式匹配。

## `use` {#module-imports}

<!-- docs-example: parse -->
```gugu
use green
use green.{bar}
use std.io.{print, println}
use std.io as io2
```

| 写法 | 效果 |
|------|------|
| `use green` | 引入模块名，访问 `green.bar` |
| `use green.{bar}` | 引入 `bar` |
| `use std.io as io2` | 模块别名 |
| `use std.io.{print as p}` | 项别名 |
| `pub use green.{bar}` | 再导出：本模块的调用者可以 `use this_mod.{bar}` |

大括号导入先查找模块的公开项和再导出，再回退到同名子模块。例如 `use std.runtime.{collect}` 导入公开函数，也可以通过 `as` 改名或用 `pub use` 再导出；它不开放同名私有实现模块，`use std.runtime.collect as hidden` 仍然报错。

禁止 `use green.*` 全打散。循环 `use` 报错。`use` 不执行代码。

用库入口的 `pub use` 让依赖方从固定模块路径访问现有声明；普通 `use` 只在当前模块引入名字。参见[把库的入口与实现文件分开](../guide/package-build.md#library-reexports)。

公开再导出的目标不存在或不可见时，错误定位到失败的 `pub use`。多个模块经同一条失败的再导出导入名称，不重复报告该根因，也不把这条依赖链诊断为循环。独立的失败导入各自报告。

标准库公开项也可直接使用 `std` 开头的完整路径，无需先 `use`：例如参数类型 `&std.test.Bencher`、公开再导出的类型 `std.collections.BTreeMap[string, int]` 与函数调用 `std.io.println("ok")`。完整路径遵守与导入相同的可见性规则，不能访问私有声明、私有导入或 `std.prelude`、`std.runtime.*` 等实现模块。类型路径解析失败时，诊断指向实际路径，而非文件末尾。

## `let`

<!-- docs-example: parse -->
```gugu
fn demo(pair: (int, int), p: Point, r: Result[int, string]) {
    let i = 0
    let i: int = 0
    let j: int
    j = 1

    let (a, b) = pair
    let Point { x, y } = p
    let Ok(v) = r else {
        return
    }
    _ = i
    _ = j
    _ = a
    _ = b
    _ = x
    _ = y
    _ = v
}
```

绑定**默认可变**。没有 `mut` / `var`。

类型可省略，必须仍能推到唯一类型。允许先声明后赋值，读取未初始化必须是编译错误（所有路径赋值分析）。先声明后赋值只允许简单标识符，见 [模式](patterns.md)。

同一块里后一个 `let x` 遮蔽前一个 `x`，引入**新槽**。已经捕获旧槽的闭包继续指向旧槽，不受遮蔽影响。模式 `let` 引入的每个绑定都是新槽。

初始化状态只从能继续执行到当前位置的前驱合流；已经 `return`、`break`、`continue` 或发散的前驱不要求赋值。循环条件与迭代器表达式在进入循环体前执行，其已完成的赋值保留到循环的正常出口；不能仅因循环体里存在赋值就认为循环后已初始化。

## 函数

```text
fn main() {
    ...
}

fn inc(i: int) int = i + 1

pub fn bar() string = "bar"

fn sum(...xs: &[int]) int { ... }

fn println[Ts: Print...](...args: Ts) { ... }
```

类型位置规则：

- 绑定、参数、字段：`名字: 类型`
- 返回类型在 `()` 后，只用空白，不写 `:` / `->`
- 函数类型：`fn(int, string) bool`
- 省略返回类型 = `()`
- `pub` 必须写全参数类型；返回非 unit 必须写出（含 `!`）

`)` 后是 `{` 或 `=` 则无显式返回类型，是类型则有（`!` 算类型）。

表达式体 `= expr`，块体 `{ ... }`。块是表达式，最后一条可以是返回值。最后一条类型为 `!` 时，函数返回类型必须是 `!` 或与 `!` 合流后的类型（例如体为 `panic(...)` 的 `fn f() int`）。

`return expr` / `return` 是类型 `!` 的表达式，从**最内层具名函数或闭包**离开，不会穿过外层。闭包里的 `return` 只离开该闭包。`?` 先交给最内层 `try` 块，没有 `try` 才 `return` 出该函数/闭包（返回类型必须实现 `Try`）。

参数是不可驳模式，见 [模式](patterns.md)。`fn add((x, y): (int, int)) int` 合法。

`main` 无参数，不必 `pub`。返回类型是 `()` 或 `Result[(), E]`（`E` 实现 `Print`）。runtime 初始化之后调用。返回 `!` 非法。返回 `Err` 的语义见 [运行时](runtime.md)。

`Result[(), E]` 的两个分支都按普通函数返回语义交付给程序入口；该规则不因目标平台或 `E` 的表示而改变。

禁止函数按签名重载。方法上的额外类型参数写在名字后面：`fn convert[U](self) U`。

`#[track_caller]`、`#[must_use]`、`#[naked]`、`#[cfg]` 和 FFI 调用属性见 [词法 · 属性](lexical.md) 与 [unsafe 与 intrinsic](unsafe.md)。用户态 `#[naked]` 函数必须是 `unsafe extern "C" fn`，体只能是一次 `asm(...)` 调用；从受管上下文调用时默认进入 `ForeignBridge[DirtyCpu]`。

## 结构体、枚举、`const`、`type`、`static`

```gugu
struct Point {
    pub x: int
    pub y: int
}

struct Empty {}

struct Meters(int)
struct Id(pub uint)

enum Maybe[T] {
    Some(T)
    None
}

enum Shape {
    Dot
    Line(int, int)
    Rect { w: int, h: int }
}

const N: int = 4
const M = 4

type Ids = Vec[int]
type Table[K] = Vec[K]

static COUNTER: int = 0
```

`const` 必须 comptime 可求值；若初始化器不依赖 late 值，则在早期 comptime 完成；若直接或传递依赖 `type_id_count()` 或 comptime `TypeId.as_int()`，则按 late comptime 完成。类型可省略，规则与 `let` 相同。`const` 没有稳定地址，编译器可以内联副本；需要早期结果的位置不能引用 late `const`。

`type Name = T` / `type Name[T] = ...`：若右侧**不是** `impl Trait`，这是透明别名（`Ids` 与 `Vec[int]` 同一类型，不能给别名单独 `impl`）。若右侧是 `impl Trait`（TAIT），这是不透明别名，见 [类型 · impl Trait](types.md)。名义包装用单字段元组结构体 `struct Meters(int)`。

透明别名的类型参数在右侧可见；使用时按声明顺序替换为类型实参，包括嵌套别名与泛型函数中的类型参数。`Table[int]` 在绑定、函数签名与字段等所有类型位置都与 `Vec[int]` 相同，不引入新的类型身份。实参数量必须与别名的参数数量一致；缺少、多余或完全省略泛型别名的实参都是编译错误。无参数别名仍直接以名字使用。

`static NAME: T = expr`：进程寿命、有稳定地址。`T` 与存储形状必须在早期确定，`expr` 必须由早期或 late comptime 求值；late 初始化只能填写规范允许的 late 标量或早期已固定形状的聚合，不能改变定义、布局或可达性。若 `T` 含堆引用，该 static 是 GC 根。读写规则与普通绑定一样（默认可变）。多个协程无同步地写同一 `static` 是数据竞争。禁止模块级 `let`。

静态值的点分字段路径先解析可见的声明根，再逐层投影字段；直接导入、导入别名和模块限定路径遵守同一规则。字段可以读取、赋值、借用或作为方法接收者，均访问原静态槽；字段可见性不因路径写法改变。常量字段可以读取，但不会因此获得可赋值或取引用的槽。

受管静态值包括 `string` 以及含受管字段的元组、结构体、数组和枚举；初始化完成前不参与根扫描。初始化完成后，GC 按当前值的类型描述追踪其受管字段；重新赋值后追踪新载荷，枚举只追踪当前变体的字段。静态值支持普通安全借用和方法调用，通过引用修改与直接赋值作用于同一存储。GC 移动载荷时回写原静态槽，静态槽本身的地址保持不变。

- `#[coroutine_local] static`：每个**协程**一份槽，随协程迁移到哪条操作系统线程都还是这一份。该协程第一次访问时在**运行时**求值 `expr`（可以分配；不必 comptime）。GC 根挂在该协程上。这是用户要的「协程本地」，不是操作系统线程本地。初始化过程中再次读取同一个 `#[coroutine_local]` 项是 panic（禁止重入）。
- 子协程首次访问协程局部项时使用自己的初始化表达式，不继承父协程已经写入的值；初始化状态和后续写入都只属于当前协程。协程结束并完成清理后撤销其对局部槽的保活；已经合法逃逸的引用继续按普通受管引用规则延长值槽寿命。
- `#[os_thread_local] static`：每个**操作系统线程**一份槽，给 FFI（`errno` 一类）。同样在该线程第一次访问时运行时求值 `expr`，重入 panic。协程在 safepoint 之后可能换到另一条操作系统线程，读到的是**当前操作系统线程**的槽。不要在 `recv` / `wait` / `yield` 前后假设还是同一份。普通请求上下文用 `#[coroutine_local]`。

函数块内的 `static NAME: T = expr` 为该声明保留进程寿命的独立槽，首次执行到声明时延迟初始化，后续执行复用该槽。初始化器不捕获参数或自动局部槽；其类型显式给出，初始化过程中重入同一槽按局部存储的重入规则 panic。它不改变普通模块级 static 的编译期初始化阶段。

进程级一次性初始化用 `std.sync.OnceLock` / `Lazy`，见 [并发](concurrency.md)。

泛型参数写 `[T]` 或混写 `comptime` 参数：`struct Block[T, comptime N: int]`、`fn repeat[T](comptime n: int, x: T) [T; n]`、`impl[T: Clone, comptime N: int] Clone for [T; N]`。数组类型写 `[T; N]`。表达式里的下标与泛型见 [类型系统 · 泛型写法](types.md)。没有 Rust 那种单独的 const 泛型语法。

结构体字面量只能写在能看见所有被赋值字段的模块里（私有字段 = 同模块，或走关联函数构造）。newtype 构造 `Meters(v)` 同样受内部字段可见性约束。

访问不存在的具名字段时，编译器可以提示一个拼写相近的字段，例如 `item.titel` 提示 `title`。只考虑当前位置可见且已启用的字段；存在多个相近候选时不猜测。提示不改变名称解析，也不自动改写源代码。

`union` 见 [unsafe](unsafe.md)。`trait` / `impl` 见 [接口](traits.md)。`comptime` 与模块级 `comptime source` 见 [编译期执行](comptime.md)。`extern` / `global_asm` / `asm` 见 [unsafe](unsafe.md)。

## 预导入

下列名字在每个模块里直接可用，不必 `use`：

`Option` `Result` `Some` `None` `Ok` `Err` `Vec` `Range` `Join` `ChanClosed` `TrySendErr` `TryRecvErr` `Panic` `panic` `Print` `Debug` `Clone` `Eq` `Ord` `Hash` `StableHash` `StableOrd` `Default` `Error` `Iter` `IntoIter` `Index` `Try` `Fn` `Any` `TypeId` `Formatter` `Hasher` `Read` `Write` `HashMap` `HashSet` `Path` `Duration`

预导入不随 `use` 生效：单文件入口与 package 的每个用户模块都直接可见上表全部名字，`use std.vec.{Vec}` 等显式导入仍然合法；模块里已有同名显式导入时以显式导入为准。

`size_of` / `align_of` / `offset_of` / `type_id` / `type_id_count` 是关键字，不必 `use`，写法见 [类型](types.md)。`print` / `println` 仍在 `std.io`。`MaybeUninit`、`LocalArena`、`SyncArena`、`transmute`、`embed_file` 在 `std.mem`；`addr_of`、`ptr_read` / `ptr_write`、`read_unaligned` / `write_unaligned`、`volatile_load` / `volatile_store` 在 `std.ptr`；`unreachable` 在 `std.hint`（见 [unsafe](unsafe.md) 与 [编译期执行](comptime.md)）。`std.src.file` / `line` / `column` / `caller` 见 [词法 · track_caller](lexical.md)。`Seek`、`BufRead`、`File`、socket、进程类型、其它集合和其它标准库项按模块路径导入，见[标准库](standard-library.md)。编译器把上表里的语言 trait 当 lang item（按名字挂钩的标准库项，见 [概述 · 术语](overview.md#terminology)）：插值、`for`、`?`、`==`、`[]`（用户类型）、`dyn Any` 必须解析到这些定义，用户不能在自己的模块里再声明同名预导入项。`TypeId` 不能由用户再定义。`Any` 的 impl 由编译器生成，见 [类型 · TypeId](types.md)。
编译器拥有但没有源码声明的标准项同样允许按其规范模块路径导入、起别名与再导出，不要求标准库伪造一个同名源码声明：非预导入类型（`std.mem.MaybeUninit` 必须一直保持同一 lang item 身份）、`std.mem`/`std.ptr`/`std.hint`/`std.platform` 的公开原语，以及 `std.runtime` 的公开运行时原语。导入别名与经模块路径到达的引用解析到同一 `External(规范路径)` 身份。`std.runtime` 的机器原语（`stack_read_word`、`alloc_bytes` 等）不是可导入项：`use` 它们报「不存在可导入项」，在源码中按限定路径调用它们报「只能由 runtime 注入源调用」。

## 结构体与枚举的值

<!-- docs-example: parse -->
```gugu
fn demo(x: int, y: int, p: Point) {
    let a = Point { x: 1, y: 2 }
    let b = Point { x, y } // 字段名与当前绑定同名的简写
    let c = Result::Ok(1)
    let d = Ok(1) // 预导入
    let e = Some(p)
    let f = None
    let g = Shape::Rect { w: 1, h: 2 }
    _ = a
    _ = b
    _ = c
    _ = d
    _ = e
    _ = f
    _ = g
}
```

结构体字面量必须写字段名（禁止只按位置的 `Point(1, 2)`，以免和函数调用、元组式枚举变体混淆）。**单字段**元组结构体除外：`Meters(3)` 与元组变体同一形状。元组式变体用 `名字(值)`。结构体式变体用 `名字 { 字段: 值 }`。无字段结构体的值写成 `Empty {}`，也可以只写类型名 `Empty`（与 `None` 那种零元构造同一观感）。禁止 `Point { x: 1, ..p }` 这种结构体更新；要改副本就逐字段写，或 `clone` 再赋值。模式里的 `Point { x, .. }` 合法，见 [模式](patterns.md)。

位置构造的实参数量必须与启用的载荷字段数一致。数量不符时，`E0041` 标出需要和实际提供的个数；多写的实参中仍会检查名称和表达式本身。若把记录构造器写成位置调用，诊断会提示改用具名字段，不会把写出的实参与字段按声明顺序配对。

结构体和记录式变体的字面量必须恰好提供每个启用的字段一次。普通表达式中，`E0041` 标出每个重复项，并给出本字面量中首次启用的同名初始化的行列；被 `cfg` 禁用的项不计入。未知字段不抵消缺失字段。比如 `Point` 需要 `x`、`y`，写 `Point { x: 1, z: 2 }` 时，诊断会指出 `z` 不存在并提示缺少 `y`。缺少多个字段时按声明顺序提示，不列出其它模块的私有字段名。未知字段后显式写出的值仍检查表达式自身的错误，不因缺少目标字段而额外要求确定该值的类型。

泛型单字段元组结构体既能从实参或上下文推断，也能显式写出类型。例如 `struct Mark[T](T)` 可用 `Mark(42)`、`Mark[byte](42)` 构造；`struct Row[T, comptime N: int]([T; N])` 可用 `Row([1, 2])` 推断为 `Row[int, 2]`。显式实参按声明顺序检查数量、种类和取值，外层标注不能覆盖它们：`let x: Mark[byte] = Mark[int](42)` 报错。`Mark::[byte](42)` 也不合法，`::[...]` 只用于泛型函数或方法。当目标为 `dyn Trait` 时，先构造具体类型，再按接口约束转换。

泛型枚举可在枚举名后显式写类型实参再限定变体，如 `Either[int, string]::Left(42)`；实参按枚举声明顺序替换该变体载荷。显式实参的数量及种类必须与枚举声明一致：类型参数接收类型，`comptime` 参数接收编译期值；即使参数未用于变体载荷，也不能互换两类实参。无载荷与结构体式变体同样适用；省略实参时仍由构造上下文推断。

这一规则也适用于预导入的 `Option` 与 `Result`。`Option[byte]::Some(42)` 的载荷是 `byte`；改成 `256` 会超出范围。`let x = Result[byte, string]::Ok(7)` 已经确定错误类型为 `string`，无需再标注。即使当前构造的是 `Ok`，外层也不能把错误类型改成 `bool`。不写枚举实参时，`Some(x)`、`Result::Ok(x)` 等仍可使用上下文推断。

限定的元组式变体也可直接从载荷和后续使用推断。例如对 `enum Packet[T, comptime N: int] { Data([T; N]) }`，`let p = Packet::Data([byte(7); 3])` 得到 `Packet[byte, 3]`。若 `Outcome[T, E]::Ok` 只携带 `T`，可由之后的调用确定 `E`；若始终没有约束，构造仍报推断错误。

用户枚举的变体不是另一层泛型函数。显式实参写在枚举名后，如 `Choice[int]::Hit(42)`；不能写成 `Choice[int]::Hit[bool](42)` 或 `Choice[int]::Hit::[bool](42)`。有上下文标注时同样不接受附在变体上的多余实参。无载荷的 `Choice[int]::Empty` 已经是值，也不能写 `Choice[int]::Empty::[bool]`。

无载荷变体没有字段可供推断，因而需要其它约束。若 `Packet[T, comptime N: int]` 另有变体 `Void`，`let p: Packet[byte, 3] = Packet::Void` 合法；也可先写 `let p = Packet::Void`，再传给接收 `Packet[byte, 3]` 的函数。仅写 `_ = Packet::Void` 则仍不足以确定参数。

即使外层泛型调用还不知道参数类型，记录构造式也可以从自己的字段推断类型实参。例如对 `fn keep[T](x: T) T = x` 和 `struct Cell[T] { value: T }`，`keep(Cell { value: 7 })` 与先把记录绑定到局部变量再传入等价。限定了枚举名的结构体式变体遵循同样规则。若上下文已确定 `Cell[byte]`，仍须检查字面量能否放入 `byte`；既未出现在字段中、也不受其它上下文约束的参数不能凭空确定。

## 名称解析与初始化顺序

编译器先为每个模块建立声明表，再解析 `use` 和声明体；同一模块中声明的先后顺序不影响类型、函数、trait、impl、`const` 和 `static` 的名称可见性，但同一命名空间内重复声明同名项是编译错误。值绑定按执行顺序建立，后声明的局部绑定可以遮蔽前一个绑定，但不能回溯使用尚未初始化的槽。

类型名、值名、模块名和构造器名分别解析；同名不自动在不同命名空间之间转换。枚举构造器在其枚举可见的范围内可用，省略限定路径时必须能唯一确定。预导入 `Some`/`Ok`/`Err` 的快捷解析只适用于未限定形式及 `Option::Some`、`Result::Ok`、`Result::Err`；其它限定路径按该路径指向的枚举变体解析。字段名只在已知结构体/元组类型上解析，方法名只在接收者类型的固有 impl 或满足约束的 trait impl 中解析。

同一模块中，`type A = int` 和 `const A: A = 21` 可以按任意顺序声明。在 `let n: A = A` 中，冒号后的 `A` 是类型，等号后的 `A` 是常量。普通值位置也可以读取与类型同名的静态项或函数值。局部值只遮蔽值位置，不会把类型标注中的 `A` 改成该局部值。

带 `::` 的路径从类型出发解析。例如 `Tag::CODE` 读取类型的关联常量，`Route::Front` 取得枚举变体。即使同名局部值、模块常量或静态项恰好也有这些字段，它们也只通过 `Tag.CODE`、`Route.Front` 访问。类型上没有对应成员时，`::` 不会回退到值的字段；也不能通过 `::` 给字段赋值或取得它的引用。此规则与声明顺序无关，同样适用于限定的变体模式、关联函数和 trait 方法调用。

若局部绑定和构造器同名，未限定的调用使用该局部值。例如，`let Meter = adjust` 后的 `Meter(2)` 调用 `adjust`，即使返回类型也叫 `Meter`；局部函数数组的 `Meter[0](2)` 先取下标再调用。局部值不可调用时报错，不回退到同名构造器。显式限定的枚举变体 `Action::Hit(2)` 不受同名局部 `Hit` 影响。这一规则也适用于预导入的 `Some`、`Ok` 和 `Err`。例如，`let Some = wrap` 之后，`Some(x)` 调用 `wrap`，而 `Option::Some(x)` 仍构造可选值。

未能解析单段值名时，诊断可以提示当前位置唯一一个拼写相近的局部名。例如 `let total = 2` 之后读取 `totla`，可提示 `total`。读取时不提示当前函数或闭包中尚未初始化的局部槽。闭包仍可提示可见的外层名称，因为外层值可以在闭包创建后、调用前赋值。提示本身不算使用、捕获或赋值，也不会改变名称解析。

用户枚举可以声明名为 `Ok`、`Err`、`Some` 或 `None` 的变体；例如 `Res::Ok(1)` 的载荷与结果类型只由 `Res` 的声明决定，不会引入标准 `Result` 的类型参数。载荷类型不匹配时应在该构造表达式报告类型错误。

`use` 只建立别名或导入，不复制声明、不执行初始化、不改变原项的可见性。导入的最终目标必须存在且对当前模块可见；别名冲突、循环导入、模块路径大小写不一致和把私有项跨模块导入都是编译错误。`pub use` 只能再导出当前模块有权访问的项。

泛型结构体的构造和模式都使用同一个导入名。例如，若 `use shape.{Cell as Item}` 导入含公开字段 `value` 的 `Cell[T]`，可以写 `let item = Item { value: 7 }` 和 `let Item { value } = item`。经 `pub use` 重命名后再导入也一样。改名不公开私有字段，也不改变枚举变体的名字。

普通 `static` 的 comptime 初始化按无环依赖求值；`const`/`static` 初始化形成循环是编译错误。`#[coroutine_local] static` 和 `#[os_thread_local] static` 不参与该编译期初始化图，而在首次访问时按[内存](memory.md)和[运行时](runtime.md)的规则初始化。

该依赖包括初始化器直接读取的项和经具名函数间接读取的项。普通编译期初始化不能通过函数调用偷渡到 coroutine-local 或 OS-thread-local 的运行时初始化域；函数自身递归不是初始化循环，经过 const/static 初始化器的环才是。

模块文件不存在、同一路径的 `foo.gg` 与 `foo/mod.gg` 同时存在、入口不属于所选 target 源码根，或用户声明保留 package/别名 `std`，都是编译错误。
