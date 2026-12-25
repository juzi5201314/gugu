# 值、句柄与传递

用户只需要四条：

1. **`f(x)` 永远合法。** 产生 `x` 的语义副本；没有 move 后再用错误，也不要求 `Clone`。
2. **`f(&x)` 是引用传递。** 引用指向绑定 `x` 的槽，callee 能改 caller 的那个槽。
3. **身份句柄复制后共享状态。** `Vec`、channel、Join、普通 GC 句柄的副本仍指向同一对象。
4. **COW 与资源是编译器管理的句柄。** string、ByteBuffer 副本共享密封 backing 但保持独立值语义；Bytes 只读共享；资源副本共享 ResourceCell，并由 Adaptive Resource Leasing 管理最后 release（语义见[内存 · Adaptive Resource Leasing](memory.md#adaptive-resource-leasing)，标准库封装见[标准库](standard-library.md#adaptive-resource-leasing)）。

`async f(x)` 在启动方求值并按相同规则准备参数。创建者返回、复用局部槽或修改自己的 COW 值，不影响子协程以后读取的按值副本；引用和身份句柄仍指向原槽或原对象。资源参数跨协程发布同一资源的租约，交接本身不额外延长最后租约的寿命。

将局部引用或数组切片传给协程、从函数返回或成功发送到通道时，原槽在引用仍可用期间保持有效，即使启动方或发送方已经返回。结构体内的引用、字段引用和再次切片遵循同一规则。`send`、`try_send` 和 `select` 中的发送都不把引用改成取值快照。缓冲通道中的数组或结构体保活其全部引用，不以引用个数或字段是否位于首个内存页为限。垃圾收集时，当前调用栈、停驻协程和缓冲通道的引用共同保活其目标，不受初始扫描缓冲区大小限制。枚举消息只保活当前变体的受管字段，其他变体在同一字节位置上的引用不会让整数被当成指针。

异步调用完成后，`Join` 仍保留整个结果，直到 `wait` 或 `select` 取得它。结果里的闭包环境和每个引用都必须保持可用，不能因为它们不在第一个字段而提前失效。

要两份互不影响的普通对象图时写 `clone`。string 与 ByteBuffer 已有 COW 值语义，不需要为了防止后续修改互相影响而 clone；资源通常不实现 Clone，复制资源值只增加同一底层资源的租约。

逃逸分析、拷贝消除、COW 封存与资源租约动作的机器级融合是 [GIR/LIR](../internals/gir-lir.md) 和 [GC 元数据](../internals/gc-metadata.md)的内部实现；这些只许改变机器码，不许变成用户可见的所有权门槛。

## 与 Rust 所有权的边界

| Rust | Gugu |
|------|------|
| 非 Copy 的 `f(x)` 是 move，再用 `x` 报错 | `f(x)` 始终合法，调用后仍可使用 `x` |
| 非 Copy 又想留下原值通常要 Clone | 参数传递不要求 Clone |
| `&` 带生命周期，逃逸时报错 | `&` 逃逸时实现自动延长槽寿命 |
| `String` 唯一拥有 backing | Gugu string 用密封式 COW 保持可复制值语义 |
| Drop 在 owner 退出时运行 | 普通类型没有 Drop；外部资源由 Adaptive Resource Leasing 在最后 lease 结束时 release |

编译器管理动作不是任意用户回调。COW 封存与资源租约管理不能由用户重载；具体 descriptor/intrinsic 只在 internals 定义。泛型结构体按其实际类型实参确定字段的传递语义；按值复制迭代器等混合聚合时，标量游标是独立副本，引用字段仍共享原对象，不能保留未替换的声明形参。

## string、身份句柄与资源句柄

常见按值与按引用传递的可观察差异为：

| 类型 | `f(x)` 的语义 | callee 修改后 caller 的值 | 可观察生命周期 |
|------|---------------|---------------------------|----------------|
| `string` | O(1) COW 值复制 | 不变；callee 写时分离 | 两份值各自保持值语义 |
| `Vec[T]` / channel / Join | 复制身份句柄 | 观察到同一共享对象状态 | 任一活句柄都保持共享状态可达 |
| File / socket / Child 等资源 | 复制同一 ResourceCell 的租约 | 观察到同一 open/closed 状态 | 最后租约结束时一次性 release |
| `&T` | 复制槽引用 | 双方访问同一槽 | 合法引用存活期间槽寿命延长 |

string 示例：

```gugu
use std.io.{println}

fn suffix(value: string) {
    value.push('!')
}

fn main() {
    let text = "ok"
    suffix(text)
    // text 仍是 "ok"；参数 backing 可以先共享，push 时分离
    println(text)
}
```

<!-- docs-example: output -->
```text
ok
```

身份句柄示例：

```gugu
fn grow(values: Vec[int]) {
    values.push(1)
}

fn demo() {
    let values = Vec::new()
    grow(values)
    // values.len() == 1；双方共享同一个 Vec 身份
}
```

资源示例：

<!-- docs-example: parse -->
```gugu
fn inspect(file: File) {
    // 按值检查同一资源；具体租约优化不可观察
    read_header(file)
}

fn demo(path: string) Result[(), IoError] {
    let file = File.open(path)?
    inspect(file)
    // file 仍合法；最后一个租约结束时自动 release
    Ok(())
}
```

方法调用对 `&Self` 自动取槽地址。`text.push` 因而修改当前 text 槽并保持其它 string 值不变；`vec.push` 修改共享 Vec 身份；`file.close` 关闭共享 ResourceCell。普通函数调用不自动给用户暴露 `&` / `*` 转换。

经引用访问字段或对字段取引用时，始终投影到原槽；自动解引用不产生被引用聚合的语义副本。只有把最终投影作为值传递、赋值或返回时，才对该投影的类型执行复制、COW 或资源动作。

`clone()` 对普通身份句柄构造语义独立的对象图。string 的 clone 允许物理共享 sealed backing，只要后续修改保持值语义。资源若要复制底层 OS 资源，必须使用该类型明确返回 Result 的 `try_clone` 或等价领域方法，不能由 Clone 隐式执行 syscall。

## 类型类别的组合规则

具体类型按字段组合下列可观察规则：

- **位值。** 标量、只含位的结构体、元组、数组、枚举；复制后两份值独立。
- **身份句柄。** `Vec`、channel、Join、函数值、dyn Trait 与受管/arena 引用；复制后共享同一身份状态。存入受管对象或静态变量的函数值仍保活原闭包环境，`dyn` 仍保活原对象；调用入口和方法表本身不是受管载荷。
- **COW 值句柄。** string、ByteBuffer 与 Bytes；复制后保持独立值语义，后续写入不能改变另一份值。
- **资源句柄。** 包含 ResourceCell 租约的类型；复制、覆盖、退出和共享必须保持一次性 release 语义。

用户结构体逐字段组合这些结果：string/ByteBuffer 字段保持 COW 值语义，Vec 字段共享同一 Vec 身份，资源字段参加租约生命周期。具体管理动作及其编码只见 [GIR/LIR](../internals/gir-lir.md) 与 [GC 元数据](../internals/gc-metadata.md)。

递归类型的字段必须是句柄或 `&T`（`next: Option[&Node]`），不能把无限大的 `Node` 嵌进 `Node`。

## `f(x)` 与 `f(&x)`

调用处按你写的做，函数参数类型必须对上：

| 参数 | 实参 | 含义 |
|------|------|------|
| `T` | `x: T` | 浅拷贝表示 |
| `&T` | `&x` | 引用传递，指向 `x` 这个绑定 |
| `T` | `&x` | 类型错误（不会偷偷解引用再拷一份，避免「我以为在共享」） |
| `&T` | `x: T` | 类型错误（不会偷偷取地址，避免「我以为在拷贝」） |

方法除外：`p.len()` 若方法接收者是 `&Self`，编译器可以插 `&p`。这是 UFCS 的糖，普通函数调用不自动取地址。这样 `f(x)` / `f(&x)` 对用户始终是可靠信号。

`&x` 的语义是 **C / Go 那种槽位地址**，不是 Rust 那种「这份值的临时租约」：

```gugu
fn demo() {
    let x = 1
    let r = &x
    x = 2
    // *r == 2，因为 r 指向 x 的槽
    _ = r
}
```

`&x` 被存起来、送进 `async`、放进结构体：槽必须活得足够久 → 编译器把该绑定**装箱到 GC 堆**（或一开始就在堆上），用户看不到生命周期错误。

## 大结构体

`f(big)` 对 1KB 的结构体仍然是浅拷贝，合法。编译器必须对超过 64 字节的按值位结构体发出 lint `large_copy`（稳定代码 `E0056`），提示改 `&T`。这不是类型错误。可用 `#[allow(large_copy)]` 关掉某一处；`#[deny]` / `#[forbid]` 升为错误并阻止镜像。实际拷贝消除和存储放置见 [GIR/LIR](../internals/gir-lir.md)。诊断通道见 [词法 · 诊断](lexical.md)。

## `clone`：只要深拷贝时才出现

<!-- docs-example: parse -->
```gugu
trait Clone {
    fn clone(self: &Self) Self
}
```

- 位值的 clone 等于语义复制（可自动实现）。
- 普通身份句柄的 clone 复制载荷并构造独立对象。
- string 与 ByteBuffer 的 clone 产生语义独立值；实现可以继续共享 sealed backing，因为任一修改都会分离。Bytes 的 clone 保留当前不可变区间，只共享不可变 backing。这些克隆与各自的普通值复制具有相同的可观察结果，不需要逐字段暴露可写存储。
- channel 与 Join 有语言给出的 `impl !Clone`。资源类型通常也 `impl !Clone`；复制资源值只共享同一个 ResourceCell，复制底层 OS 资源必须使用领域 `try_clone`。
- 混合结构体可 `#[derive(Clone)]`：字段都 Clone 才行。
- **任何类型不实现 Clone 也能传入 `f(x)`。**

没有用户级 Copy trait。内部 `memcpy`、COW 封存、资源租约动作与跨协程发布由 [GIR/LIR](../internals/gir-lir.md)选择，不构成额外的源码规则。

## `Vec` / 切片与再分配

`Vec` 的权威状态属于共享身份。容量增长可以改用新 backing；已经存在的 `&[T]` 仍指向其原切片并保持有效，直到该引用寿命结束。不会出现 Rust 那种“再分配后引用悬空因此必须借用检查”。

同一 `Vec` 上的 `push` 所有持有该句柄的人都看得见。并发写入同一 `Vec` 是数据竞争，用 `chan` / `std.sync`。

## 什么时候写 `&x`

日常按值传 string、Vec、channel 或资源即可。`f(&x)` 表示 callee 需要直接访问或换掉 caller 的绑定槽，不是“让类型可以传递”的许可证。

用户结构体默认按字段产生语义副本。需要共享同一可变身份时，把对象放在 GC 句柄、标准身份容器或 `&T` 后面；需要外部资源寿命时，由标准库或 FFI 包用 `std.resource` 的受限 ResourceCell 封装，不能手写 GC finalizer。

## 语义管理与实现优化

普通位值与身份句柄的浅拷不调用用户代码。COW seal和 resource lease动作同样不是可重载用户回调；赋值、参数传递、返回、模式绑定、聚合构造和 `dyn Any` 擦除都必须得到本章前述类型类别规定的同一结果。

重新给绑定赋值时，旧资源值的租约先结束，再把新值写入；此前指向该槽的 `&T` 观察新值。首次写入没有旧租约，不能释放尚未初始化的槽。结构体或 tuple 的聚合赋值按资源字段逐一结束旧租约，每个 projection 独立判断是否已初始化：一个字段写入不能把兄弟字段判为已初始化，完整写入父聚合则覆盖其所有字段。projection 写入必须结束该 projection 中原有租约，不能只因外层 local 未变就跳过 release。panic 展开与正常退出都只结束相应已初始化的活跃资源槽的租约。闭包和 `async` 可以捕获资源绑定；捕获保持同一个槽及其租约存活，创建者退出不结束被捕获槽的租约，显式关闭仍由所有使用者共享。捕获同一个槽本身不是资源值复制，不额外增加租约；槽不可达后结束其持有的租约。收集器物理移动对象不是语义复制，不能因此 seal COW 或增加租约。

标准库 `std.mem.swap`、`replace` 与 `take` 同样通过安全引用读写槽位。返回的旧值保持普通语义复制结果：标量及 COW 值保留独立值语义，身份句柄仍共享原对象，资源值仍参加同一正常租约管理；原槽的别名则观察新值。这些函数不是隐式 `clone` 或 move，也不提供并发同步。
例如从 `listener.accept()` 的成功结果解构出的 `TcpStream` 可以直接由 `async { handle(stream) }` 捕获。离开该 `match` 臂不关闭连接；这里无需手工发布或转换为裸句柄。

值物化、最后使用消除、栈放置、精确根和屏障的选择由 [GIR/LIR](../internals/gir-lir.md)、[栈图](../internals/stack-maps.md)与 [GC 元数据](../internals/gc-metadata.md)唯一规定。分析不确定时仍必须接受合法程序并选择保持本章语义的表示，不能报告生命周期、move 或「需要 Clone」错误。
