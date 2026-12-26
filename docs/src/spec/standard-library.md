# 标准库

本章规定标准库的公开边界、模块组织和语言直接依赖的接口。标准库不是可替换 runtime：它与程序、GC、调度器一起参加闭世界编译，但普通接口仍以 Gugu 源码实现；只有 syscall、原子、栈切换、GC 屏障和同级底层能力使用 intrinsic。

## 公开边界

工具链只提供一个保留 package：`std`。不公开 `core` / `alloc` 分层，也不定义脱离 GC、调度器或 runtime 的第二套 `no_std` 程序模型。

公开模块至少包括：

```text
std.option        std.result        std.iter          std.ops
std.error         std.cmp           std.text          std.fmt           std.hash
std.collections   std.io            std.path          std.fs
std.net           std.process       std.env           std.time
std.random        std.math          std.sync          std.resource
std.mem           std.ptr           std.ffi           std.panic
std.runtime       std.signal        std.src           std.syntax
std.test
std.build         std.hint
```

`std.runtime` 与 `std.signal` 是公开的运行时控制和信号订阅 facade；runtime、collector、scheduler、platform 和 intrinsic 的实现模块仍是 `std` 的私有实现，不是 package API。用户不能在清单、依赖别名或源树中定义 `std`，见[包、依赖与构建模型](packages-builds.md)与[声明与模块](declarations.md)。

`std` 的私有实现模块由工具链随 compiler 内建源树注入，与用户源码走同一条解析、cfg 与检查路径。它们不是可导入的 package API：只有 `std` 内部的模块可以互相引用，非 `std` 模块导入 `std.runtime` 的私有子模块、`std.platform` 等实现模块一律按保留名拒绝（`E0031`）；公开的 `std.runtime` facade 可以正常导入。用户源码占用内建逻辑路径同样是 `E0031`。

拒绝规则同样适用于模块别名、花括号导入私有子模块、`pub use` 再导出及不经过 `use` 的完整路径调用；`unsafe` 不授予私有模块访问权限。内建来源以工具链登记为准，不能通过伪装模块名取得。

## 平台范围与内存账本 {#platform-ranges-ledger}

`std.platform` 是 `std` 的私有实现模块，向 runtime、collector 与调度器提供平台范围原语。它们绑定 IR 原语，只能在 `unsafe` 块内调用（`E0041`），且不接受类型实参：

```text
reserve_aligned(bytes, alignment) RangeId
commit(range) uint            decommit(range) uint       release(range)
protect_guard(range)          unprotect(range)           zero(range)
wait(word, expected) bool     wake(word, count) uint     entropy(bytes) *byte
set_dump_policy(range, policy)                           low_memory_hint() bool
huge_page_hint(range)
```

固定操作集合、二次幂 extent 阶梯、range 状态迁移与失败分类由 compiler 持有的平台范围契约固定（当前 schema 2）；`commit` 与 `decommit` 返回无符号平台状态字，0 表示成功，非零交给 runtime 的平台错误处理。只有成功后才能更新提交标志和 committed 账本；decommit 失败保持原提交状态，成功仅归还提交页、保留虚拟 reservation，之后复用必须重新 commit。`std.platform` 的每个入口都对应契约目录中的一项，新增操作必须同时登记契约、Gugu 源码与 GIR/LIR 原语。

平台范围的生命周期是 `reserved → committed → decommitted → released`。`reserve_aligned` 只取得虚拟地址，不占物理页；`commit`/`decommit` 以平台页为粒度推进同一 range 的子区间；`release` 归还整个 range。地址只在 `reserved` 与 `committed` 期间有效，`decommitted` 与 `released` 的 range 不得解引用。

保护边界可在 reservation 尚未提交时建立，不隐式提交 payload。内部 stack arena 使用首尾各一页的保护范围，逐栈分配与回收不改变 arena 内部页权限；已受保护范围不能被普通子区间 commit 重新开放。未提交保护页只计入预留虚拟容量，不能作为已提交物理页重复记账。

每个 owner 在每个 memory domain 上持有自己的 extent arena，arena 按二次幂 class 阶梯切分。`decommit` 只在四类条件同时成立时发生：allocator、scanner、forwarder 三路 lease 全部归零，extent 上没有 live 或 queued slot，没有在途 return 消息，且 queue-page grace 已走完固定步数。任一条不成立时范围保持 committed，诊断必须点名未满足的具体条件；不得因为「看起来空闲」就撤销仍被使用的页。

平台失败统一映射为三个类别，Linux 与 Windows 的映射逐项一致：`OutOfMemory`、`ResourceExhausted`、`RuntimeInvariant`。同一失败在两个目标上必须落到同一类别，契约 verifier 拒绝任何 profile 之间的漂移。失败类别是诊断与恢复策略的依据，不是可捕获的异常。

内存压力统计不重复计数。`range_reserved_bytes` 只统计已预留但尚未提交的虚拟地址；`runtime_committed_bytes` 只统计已提交的物理页，两者严格互斥。`pending_return_bytes`、`owner_cache_bytes`、`reclaimable_bytes` 与 `live_bytes` 是 `runtime_committed_bytes` 的互斥分类，逐项相加恰好等于它；limit 判断不得把同一物理页计入多个分类。完整字段口径见[运行时](runtime.md#gc-stack-runtime-control-api)。

`std` 提供语言基座、集合、文本、格式化、I/O、文件、路径、transport 网络、进程、环境、时间、运行时控制、信号、同步、机器数值、随机、FFI、测试和构建接口。JSON、正则表达式、压缩、密码学、TLS、HTTP、WebSocket、QUIC、数据库、时区数据库、命令行框架和大文本 Rope 不属于 `std`；它们可以由官方 Registry package 提供，并独立于工具链发布。工具链自身的命令行接口见[工具链与命令行](toolchain-cli.md)。

## Prelude

除[声明与模块](declarations.md)已有的语言基座外，所有模块固定预导入下列名字：

```text
Error Default Hash StableHash StableOrd Print Debug Formatter Hasher
Read Write HashMap HashSet Path Duration
```

`Seek`、`BufRead`、`File`、socket、进程类型、其它集合和其它标准库项必须显式 `use`。Prelude 是封闭兼容面；标准库新增公开类型不会自动进入 Prelude。预导入名保留给 `std` 自己的定义：只有工具链随 compiler 注入的内建源单元可以声明它们（例如 `std.collections` 声明 `HashMap` 与 `HashSet`），用户源码声明同名项仍是 `E0031`。

## 普通槽操作

`std.mem` 提供 `swap[T](left: &T, right: &T)`、`replace[T](slot: &T, value: T) T` 和 `take[T: Default](slot: &T) T`，不加入 Prelude。`swap` 保存左槽的语义副本，再依次将右槽的值写入左槽、将保存值写入右槽；两引用指向同一槽时值不变。`replace` 在实参求值完成后读取原槽，写入新值并返回原值的语义副本。`take` 先调用一次 `T` 的 `Default` 构造新值，再执行 `replace`；默认构造通过别名造成的槽变更会反映在随后读取的原值中。若默认构造 panic，本函数不继续替换原槽，但不撤销构造器自身的副作用。

这些操作不要求 `Clone`，不引入 move、原子交换、原始内存重解释或额外所有权规则，并遵守[值、句柄与传递](passing.md)的普通赋值语义。

## 按全序选择两个值

`std.cmp` 提供 `min[T: Ord](left: T, right: T) T`、`max[T: Ord](left: T, right: T) T` 和 `min_max[T: Ord](left: T, right: T) (T, T)`。三者都只比较一次，不要求 `Clone` 或 `StableOrd`，不加入 Prelude。

`min` 取较小者，`max` 取较大者；比较相等时分别取左侧和右侧。`min_max` 按非降序返回两个输入，相等时保持原顺序。比较依据是 `T` 的 `Ord`，不因其它字段或存放位置而改变相等时的选择。

`std.cmp.Reverse[T]` 用于复用按 `Ord` 排序的算法，同时反转次序。用 `Reverse[T]::new(value)` 构造，通过公开字段 `value` 读取原值。`T` 实现 `Eq` 时包装值仍按原值判等；`T` 实现 `Ord` 时，包装值只交换比较的两个操作数，不对 `cmp` 返回值取负。因此可用 `BinaryHeap[Reverse[int]]` 先弹出底层最小的 `int`。`Reverse` 不加入 Prelude。

`T: Hash` 时，`Reverse[T]` 将同一 hasher 原样交给载荷的 `Hash` 恰好一次，不额外馈送包装标签，也不要求 `Eq` 或 `Ord`。`T: Eq + Hash + StableHash` 时包装值实现 `StableHash`，`T: Ord + StableOrd` 时实现 `StableOrd`，可分别作为哈希集合和有序集合的键。反序有序集合按底层值的降序遍历；嵌套两层恢复原次序。包装按值保存载荷，修改调用方的包装值不会改变已经复制入集合的键，也不会使不稳定的载荷获得稳定键承诺。

## 错误模型

标准库使用具体、可穷举的领域错误。文件和通用 I/O 返回 `std.io.Error`，地址解析返回 `std.net.ParseError`，文本解析返回相应解析错误；不能把所有失败折叠进一个无边界的通用错误结构。

所有可作为通用错误处理的具体错误实现预导入的 `std.error.Error`：

```text
trait Error {
    fn message(self: &Self) string
    fn source(self: &Self) Option[&dyn Error]
}
```

`message()` 供人阅读，不是稳定机器协议；程序必须匹配具体错误的枚举变体或 kind，不能解析消息文本。`source()` 返回直接原因，没有原因时返回 `None`。错误链必须无环。具体错误另外实现 `Print` 与 `Debug`。

用户定义的错误与标准库错误遵守相同接口：`source()` 可以直接返回 `Option::None`，也可以返回已有原因的 `Some(&dyn Error)`。调用者可以匹配该 `Option`，并通过其中的动态引用继续调用 `message()` 与 `source()`；未附加原因的 `std.io.from_native_error` 结果返回 `None`。

`std.io.Error` 的 `Print` 输出与其 `message()` 相同，便于 `main` 的错误返回和显式日志使用同一错误描述。

`text.EncodingError`、`path.UnicodeError`、`ffi.NulError` 与 `ffi.InvalidCString` 的 `Print` 也写出 `message()`。`Debug` 保留类型名和存在的 `offset` 字段；`io.Error` 的 `Debug` 写出 `io.Error::` 与变体名，`Other` 还包含 `code` 和 `source`。嵌套在 `Option`、`Result` 等聚合值中时同样保留这些信息。例如 `Err(EncodingError { offset: 3 })` 不应缩成 `Err()`。这些输出用于诊断，不是序列化格式。

只需判断外层变体时，`Option[T]` 提供 `is_some()` 和 `is_none()`，`Result[T, E]` 提供 `is_ok()` 和 `is_err()`。它们接收 `&Self`，返回 `bool`；匹配相应变体时为真，不比较载荷，也不要求 `T` 或 `E` 实现相等比较。

`Option[T].take()` 和 `replace(value: T)` 接收 `&Self` 并返回 `Option[T]`，即写入前原槽中可选值的语义副本。`take()` 将原槽写为 `None`；`replace` 将原槽写为 `Some(value)`。两者只操作最外层变体，因此 `Some(None)` 仍是有值的可选值，不会被展开。`replace` 的实参和调用接收者按普通方法调用规则求值，方法体在实参求值完成后才读取原槽。这两个操作不要求载荷实现 `Clone`、`Default` 或比较，也不调用 `clone`。引用原槽的别名观察到写入后的值；此前复制的 Option 容器仍保留自己的变体，载荷内部的共享身份遵循普通值传递规则。

`Option[T]` 实现 `IntoIter`，其 `Item` 为 `T`、`Iter` 为 `std.iter.Once[T]`；`iter(self: &Self)` 同样返回 `Once[T]`。`None` 不产生元素，`Some(value)` 只产生一次 `value`，包括 `Some(None)` 中的内层 `None`。创建和复制游标遵循普通按值传递，不改变原 Option 槽，也不要求载荷额外的 trait。原槽后续 `take`、`replace` 或重新绑定不改变已有游标的外层变体；载荷内部的共享身份保持其普通语义。Option 自身不是 `Iter`，因此 `Option.take()` 仍是槽操作，`iter().take(n)` 是迭代适配器。

`Result[T, E]` 同样实现 `IntoIter`，其 `Item` 为 `T`、`Iter` 为 `std.iter.Once[T]`；固有的 `iter(self: &Self)` 返回相同游标。显式迭代等价于先取 `ok()` 再遍历所得 Option，`Ok(value)` 产生一次 `value`（包括 `Ok(None)`），`Err(error)` 不产生元素。这不是隐式错误转换或 `?` 传播；原 Result 槽仍保留自己的变体和载荷，错误可由 `err()` 或匹配读取。创建和复制游标不要求 `T`、`E` 实现额外 trait，原槽重新绑定不改变已有游标；载荷内部共享身份遵守普通传值规则。Result 自身不是 `Iter`。

若还要检查载荷，可用下面的固有方法。它们按值接收容器。谓词实参与普通调用一样求值；只有外层变体匹配时才调用一次谓词，不展开嵌套容器。

| 接收者 | 方法 | 匹配的变体 | 不匹配时 |
| --- | --- | --- | --- |
| `Option[T]` | `is_some_and(f: fn(T) bool)` | `Some(v)` 返回 `f(v)` | `false` |
| `Option[T]` | `is_none_or(f: fn(T) bool)` | `Some(v)` 返回 `f(v)` | `true` |
| `Result[T, E]` | `is_ok_and(f: fn(T) bool)` | `Ok(v)` 返回 `f(v)` | `false` |
| `Result[T, E]` | `is_err_and(f: fn(E) bool)` | `Err(e)` 返回 `f(e)` | `false` |
| `Option[T]` | `filter(f: fn(T) bool)` | `Some(v)` 在 `f(v)` 为真时保留原值，否则返回 `None` | `None` |

`filter` 返回 `Option[T]`，不额外调用 `clone`。传给谓词的引用或共享句柄仍然指向原来的对象。

`Option[T].inspect(visit)` 和 `Result[T, E].inspect(visit)` 在 `Some(value)` 或 `Ok(value)` 时立即调用一次 `visit(value)`。`Result[T, E].inspect_err(visit)` 只在 `Err(error)` 时立即调用一次 `visit(error)`。回调按值接收对应载荷并返回 `()`。三种方法都按值接收容器，返回原容器，不检查内层变体，不要求载荷实现 `Clone`。载荷是引用或共享句柄时，回调仍可通过它修改原对象。

用 `inspect_err` 记录错误后继续处理原结果，见[字号校验示例](../guide/getting-started.md#observe-result-error)。

`?` 仍按[表达式与语句](expressions.md)要求传播相同错误类型。可以先用下列固有方法显式转换，再用 `?`；标准库不提供隐式错误装箱。 跨层保留具体错误的完整示例见[用 `map_err` 转换错误类型](../guide/getting-started.md#adapt-result-errors)。

| 接收者 | 方法 | 结果 |
| --- | --- | --- |
| `Option[T]` | `ok_or(error: E)` | `Some(value)` 变成 `Ok(value)`，`None` 变成 `Err(error)`。实参按普通调用规则求值。 |
| `Option[T]` | `ok_or_else(error: fn() E)` | 与 `ok_or` 一样返回 `Result[T, E]`，但只在 `None` 时调用一次 `error()`。 |
| `Result[T, E]` | `map_err(convert: fn(E) D)` | 返回 `Result[T, D]`。保留 `Ok(value)`，只对 `Err(e)` 调用一次 `convert(e)` 并返回 `Err`。 |
| `Result[T, E]` | `ok()` | 返回 `Option[T]`。`Ok(value)` 变成 `Some(value)`，`Err` 变成 `None`。 |
| `Result[T, E]` | `err()` | 返回 `Option[E]`。`Err(error)` 变成 `Some(error)`，`Ok` 变成 `None`。 |

`ok()` 和 `err()` 按值接收容器，只保留选中一侧的载荷，不展开嵌套容器。比如对 `Result[Option[int], string]` 的 `Ok(None)` 调用 `ok()` 得到 `Some(None)`。

`Option[T].zip(other: Option[U])` 返回 `Option[(T, U)]`，只有两边都是 `Some` 时才返回按原顺序配对的值。实参总是先求值，即使左侧为 `None`。`Option[(T, U)].unzip()` 把 `Some((x, y))` 拆成 `(Some(x), Some(y))`，把 `None` 拆成 `(None, None)`。两者只看最外层：`Some(None)` 也能参与配对。

`transpose()` 按值交换 `Option` 与 `Result` 的最外两层，保留缺值、成功和失败三种状态。下面两列互为逆转换，`T` 和 `E` 本身是容器时不再展开它们。

| `Option[Result[T, E]]` | `Result[Option[T], E]` |
| --- | --- |
| `None` | `Ok(None)` |
| `Some(Ok(value))` | `Ok(Some(value))` |
| `Some(Err(error))` | `Err(error)` |

`flatten()` 按值合并同类容器的最外两层。

- `Option[Option[T]]` 返回 `Option[T]`。`Some(inner)` 返回 `inner`，外层为 `None` 也返回 `None`。
- `Result[Result[T, E], E]` 返回 `Result[T, E]`。`Ok(inner)` 返回 `inner`，外层为 `Err(error)` 时保留该错误。两层错误类型必须相同，不做隐式转换。

`Option[T]` 与 `Result[T, E]` 的 `unwrap_or(default: T)` 返回 `Some` 或 `Ok` 内的值，遇到 `None` 或 `Err` 时返回 `default`。与普通方法调用一样，即使最终不用默认值，调用前也会对默认实参求值一次。

`unwrap_or_else` 只在缺值或失败时调用一次回退函数。`Option[T]` 接受 `fn() T`；`Result[T, E]` 接受 `fn(E) T`，回退函数收到 `Err` 中的错误。两种方法都按值接收容器并返回 `T`，不展开内层的 `Option` 或 `Result`。

若 `T: Default`，`Option[T]` 和 `Result[T, E]` 还提供 `unwrap_or_default()`。`Some(value)` 和 `Ok(value)` 直接返回载荷；`None` 和 `Err(error)` 调用一次 `T::default()` 并返回其结果。该方法不要求错误类型 `E` 实现 `Default`。

若备选值本身也是容器，使用 `or(other)` 或 `or_else(fallback)`。二者都保留原来的 `Some(value)` 或 `Ok(value)`，只在 `None` 或 `Err(error)` 时改用备选容器，不再包一层。`or` 的实参总是在调用前求值。`or_else` 仅在缺值时调用一次 `fallback()`，或在失败时调用一次 `fallback(error)`。对 `Option[T]`，备选容器仍是 `Option[T]`；对 `Result[T, E]`，备选容器和返回值可以是另一种错误类型的 `Result[T, D]`。

`map_or(default: U, f: fn(T) U)` 在 `Some(value)` 或 `Ok(value)` 上返回 `f(value)`，否则返回 `default`。默认实参在调用之前求值一次。若只想在缺值或失败时计算默认值，使用 `map_or_else(fallback, f)`：`None` 调用 `fallback()`，`Err(error)` 调用 `fallback(error)`，有值则调用 `f(value)`。两个回调返回相同的类型 `U`，只调用选中的那个一次，结果不再包进容器。

若只需转换成功值，`Option[T]` 与 `Result[T, E]` 还提供以下固有方法。接收者为 `Some(value)` 或 `Ok(value)` 时只调用一次回调；遇到 `None` 或 `Err(error)` 时不调用回调，保留原来的缺失状态或错误值。

| 接收者 | 方法 | 成功时的返回值 |
| --- | --- | --- |
| `Option[T]` | `map(f: fn(T) U)` | `Some(f(value))` |
| `Option[T]` | `and_then(f: fn(T) Option[U])` | 直接返回 `f(value)` |
| `Result[T, E]` | `map(f: fn(T) U)` | `Ok(f(value))` |
| `Result[T, E]` | `and_then(f: fn(T) Result[U, E])` | 直接返回 `f(value)`；错误类型必须仍为 E |

## comptime capability registry {#comptime-capability-registry}

官方编译器维护一份 compiler-owned、封闭的 comptime capability registry。凡是 lang item、
intrinsic 或标准库函数调用，只有按解析后的稳定身份登记且当前 comptime 执行域获准时才能
执行；编译器禁止按函数名称匹配，也禁止因为函数体当前看起来没有副作用就自动授予能力。
用户代码不能用属性扩展 registry。普通用户函数可以由 comptime 调用，但编译器必须传递
检查其全部静态 callee；最终遇到的每个语言/标准库操作仍须命中 registry。

registry 区分 `EarlyConst`、`SourceExpand` 与 `LateConst` 三个执行域，并为每个条目记录允许
的域、是否使用 evaluator heap、允许读取的显式输入、结果种类和 evaluator revision。未登记
调用或执行域不匹配产生 `comptime-capability` 编译错误，不能推迟到运行时，也不能用空结果
继续。标准库以 Gugu 实现的登记函数还必须由编译器构建验证器证明其 body 只调用同域允许
的能力；registry 声明与 body 不符是编译器构建错误。

标量运算、固定形状值的构造、`Option` / `Result` 构造与模式匹配、`?`、局部绑定和控制流是
evaluator 的语言核心，不作为可伪造的函数条目。当前规范要求 registry 恰好开放下列标准
能力组；未来增加或删除组必须改变 registry revision 和 compiler identity：

| 能力组 | comptime 执行域 | 允许的效果与输入 |
|---|---|---|
| `panic` | `EarlyConst`、`SourceExpand`、`LateConst` | 终止当前求值并产生编译诊断 |
| `size_of`、`align_of`、`offset_of`、符号化 `type_id`、`TypeId.name` | 三个域 | 只读已登记类型、布局与规范类型名；late 阶段不能发现新类型 |
| `type_id_count`、comptime `TypeId.as_int` 与依赖编号的序比较 | `LateConst` | 只读已冻结 type universe |
| `std.src.file`、`line`、`column` | `EarlyConst`、`SourceExpand` | 只读调用点的逻辑源范围 |
| `std.mem.embed_file` | `EarlyConst`、`SourceExpand` | 读取并登记受 package 输入根约束的文件 |
| `std.syntax.parse_source`、`parse_expr`、`parse_items`、`parse_type`、`parse_pattern` | `SourceExpand` | 只读 parser schema 与 source slot，返回 compiler-owned `ParsedSource` |
| `string` 的构造、容量/长度查询、修改、范围快照、字符/字节遍历与 `+` / `+=` | 三个域 | 只使用 evaluator heap；返回结果仍受各域的物化规则限制 |
| 静态 f-string 格式化、`Formatter` 写入，以及标量、string、`Option`、`Result`、固定数组和元组的内建格式 trait 实现 | 三个域 | 只写 evaluator 内的 string；用户格式 trait 实现继续做传递 capability 检查 |
| `SyntaxError` 的 `Error` / `Print` / `Debug` 实现 | `SourceExpand` | 只读确定的 parser 错误记录 |
| `Atomic::new`、`Mutex::new`、`RwLock::new`、`Condvar::new`、`OnceLock::new`、`Lazy::new` | `EarlyConst`、`SourceExpand` | 只构造可物化初始位状态，不执行同步、等待或发布 |

本表之外的标准库函数、方法和 intrinsic 默认不在任何 comptime 执行域中可调用；运行时
实现使用的纯函数也不会因此自动获得 comptime 能力。未来新增能力必须登记能力组、执行域、
输入和结果限制，并提升 registry revision 与 compiler identity。
`LateConst` 即使临时使用 evaluator string 或聚合值，最终也只能发布规范允许的标量叶值。
`SourceExpand` 返回 `ParsedSource` 是 compiler-owned 结果例外，不能物化为普通常量。registry
摘要、执行域和每个条目的 evaluator revision 都是编译输入；缓存命中不得绕过 capability
检查。具体表示与验证见[comptime 与抽象分析](../internals/comptime-analysis.md)。

## `std.syntax` 编译期源码解析

`std.syntax` 只在 `comptime` 脚本中可用，是语言级源码宏的解析入口。它使用当前
compiler identity 的 lexer/parser；它不是运行时字符串解析器，也不执行解析结果中的
代码。

```text
struct ParsedSource
struct SyntaxError

fn parse_source(text: string) Result[ParsedSource, SyntaxError]
fn parse_expr(text: string) Result[ParsedSource, SyntaxError]
fn parse_items(text: string) Result[ParsedSource, SyntaxError]
fn parse_type(text: string) Result[ParsedSource, SyntaxError]
fn parse_pattern(text: string) Result[ParsedSource, SyntaxError]
```
`SyntaxError` 实现 `std.error.Error`，其 `message()`、错误 kind、源文本范围和错误链均
是确定的；实现不得把 parser 内部地址、线程状态或随机恢复编号暴露给脚本。

`ParsedSource` 是 compiler-owned 的不透明片段值，只能由上述 `parse_*` 函数产生，且
只能在当前 comptime action 中保存、传递和返回给 `comptime source`。它不能构造、复制
到运行时对象、写入 `static`、发送到 channel、转成原始指针或物化进目标镜像。

`parse_source` 使用外围源码宏的 source slot；其它入口固定要求表达式、item 列表、
类型或模式。解析成功并不表示片段的名称、类型、trait、初始化、unsafe 或 ABI 约束
成立；宏展开后这些约束回到主编译前端检查。解析失败返回 `SyntaxError`，脚本可以
捕获并转换为自己的 `Error`；宏边界返回的最终 `Err` 才成为编译诊断。

## 可变 COW `string` {#mutable-cow-string}

`string` 是合法 UTF-8 的可变值，不是共享可变身份对象。赋值、参数传递、返回和模式绑定产生语义独立的 string 值；实现先共享只读 backing，直到任一值发生修改。

string 表示允许两种形态：

- 短 UTF-8 文本直接内联在 string 值表示中，不分配；具体内联上限是目标实现细节，不是 C ABI。
- 较长文本保存 backing、起始 byte offset 与 byte 长度。backing 处于 `Unique(owner_coroutine)` 或 `Sealed` 状态。

`Unique` 且覆盖完整 backing 的 string 可以原地修改。发生真实值复制、取得持久快照、写入可能逃逸的 GC 对象、发布到另一协程或作为集合键保存时，backing 单向变为 `Sealed`。修改 sealed、子区间或容量不足的值必须分离到新 unique backing；其它 string 值和旧快照不受影响。

编译器可以用闭世界逃逸摘要把只在调用期间读取的按值参数降为 borrow，把最后一次使用降为 transfer；这类优化不得 seal backing。分析失败时合法降级是 seal，不得产生 move、生命周期或 `Clone` 错误。跨协程发布必须在接收方可见该值之前完成 seal。

最低固有接口为：

```text
fn new() string
fn with_capacity(capacity: int) string
fn len(self: &Self) int
fn cap(self: &Self) int
fn is_empty(self: &Self) bool
fn is_ascii(self: &Self) bool
fn eq_ignore_ascii_case(self: &Self, other: string) bool
fn clear(self: &Self)
fn reserve(self: &Self, additional: int)
fn shrink_to_fit(self: &Self)
fn push(self: &Self, value: char)
fn push_string(self: &Self, value: string)
fn pop(self: &Self) Option[char]
fn insert(self: &Self, byte_offset: int, value: char)
fn remove(self: &Self, byte_offset: int) char
fn truncate(self: &Self, byte_len: int)
fn replace_range(self: &Self, range: Range, value: string)
fn byte_at(self: &Self, byte_offset: int) Option[byte]
fn char_at(self: &Self, scalar_index: int) Option[char]
fn is_char_boundary(self: &Self, byte_offset: int) bool
fn checked_slice(self: &Self, range: Range) Option[string]
fn find(self: &Self, pattern: string) Option[int]
fn rfind(self: &Self, pattern: string) Option[int]
fn contains(self: &Self, pattern: string) bool
fn split_once(self: &Self, separator: string) Option[(string, string)]
fn rsplit_once(self: &Self, separator: string) Option[(string, string)]
fn split(self: &Self, separator: string) Split[string]
fn splitn(self: &Self, limit: int, separator: string) Split[string]
fn rsplit(self: &Self, separator: string) RSplit[string]
fn rsplitn(self: &Self, limit: int, separator: string) RSplit[string]
fn replace(self: &Self, pattern: string, replacement: string) string
fn replacen(self: &Self, pattern: string, replacement: string, limit: int) string
fn repeat(self: &Self, count: int) string
fn starts_with(self: &Self, prefix: string) bool
fn ends_with(self: &Self, suffix: string) bool
fn strip_prefix(self: &Self, prefix: string) Option[string]
fn strip_suffix(self: &Self, suffix: string) Option[string]
fn trim(self: &Self) string
fn trim_start(self: &Self) string
fn trim_end(self: &Self) string
fn trim_ascii(self: &Self) string
fn trim_ascii_start(self: &Self) string
fn trim_ascii_end(self: &Self) string
fn split_whitespace(self: &Self) SplitWhitespace
fn chars(self: &Self) impl IntoIter
fn char_indices(self: &Self) impl IntoIter
fn bytes_view(self: &Self) Bytes
fn normalize(self: &Self, form: NormalizationForm) string
```

`len`、capacity、range 与修改位置都按 byte 计。`char_at` 按 Unicode scalar 计并允许线性复杂度；需要全量处理时使用 `chars()`。`cap()` 不小于 `len()`；`with_capacity`、`reserve` 与 `shrink_to_fit` 只是容量提示，不改变内容。负 capacity、负 additional 或用于访问元素的负索引 panic。`insert`、`remove`、`truncate`、`replace_range` 和 string range 的端点必须在范围内且位于 UTF-8 scalar 边界，否则 panic。

`string.pop()` 移除并返回当前视图的最后一个 Unicode 标量，空串保持为空并返回 `None`。它不合并组合标记：例如 `let s = "e\u{301}"`，第一次 `s.pop()` 返回 `Some('\u{301}')`，留下 `"e"`。已有的字符串副本、字节视图和字符迭代器保留原内容。

`string.is_ascii()` 与 `Bytes.is_ascii()` 只检查当前视图：所有字节都小于 128 时返回 `true`，空视图也返回 `true`。NUL 和 DEL 都属于 ASCII；原始字节不要求是合法 UTF-8。检查最多线性扫描一次，遇到首个非 ASCII 字节即可返回，无须分配或复制内容。

`string.eq_ignore_ascii_case(other)` 和 `Bytes.eq_ignore_ascii_case(other)` 比较两个同类视图。只有 ASCII 的 `A` 到 `Z` 与对应的小写字母可互换，其余字节必须相同。例如 `"茶A"` 与 `"茶a"` 相等，`"É"` 与 `"é"` 不相等，`"ß"` 与 `"SS"` 也不相等。比较不分配转换后的副本，不要求 `Bytes` 是合法 UTF-8。需要 Unicode 大小写折叠时，请对字符串使用 `case_fold()`。 [大小写比较示例](../guide/getting-started.md#choose-case-comparison)演示两种方法的适用场景。

`is_char_boundary(i)` 在常数时间内判断 `i` 能否作为当前字符串的 UTF-8 切片端点。0 和 `len()` 均为合法端点；负数、超过长度的偏移和落在续字节上的位置均返回 `false`，不触发 panic。

`string.checked_slice(start..end)` 和 `Bytes.checked_slice(start..end)` 按当前视图的字节偏移截取左闭右开区间。要求 `0 <= start <= end <= len()`，字符串还要求两个端点都是 UTF-8 标量边界。不满足要求时返回 `None`。合法区间返回同类型的 `Some` 快照，包括长度为零的区间。`Bytes` 不解码 UTF-8，允许单独截取续字节。

`char_indices()` 创建同时实现 `Iter` 和 `IntoIter` 的快照迭代器，依次给出 `(int, char)`，分别是每个 Unicode 标量的起始字节偏移和标量本身。偏移相对于当前字符串的起点，切片中的第一个标量也从 0 开始。空串不产生元素。修改原字符串不会改变已经创建的迭代器。

`chars()`、`char_indices()` 和 `Bytes.iter()` 的迭代器还可用 `next_back()` 从末尾读取。它和 `next()` 消费同一段未读区间，交替读取不会重复元素，两端相遇后都返回 `None`。字符按完整 Unicode 标量返回，偏移始终相对于创建迭代器时的字符串；字节迭代器只读一个原始字节，不要求 UTF-8 有效。复制迭代器不会共享消费进度。

`trim_start`、`trim_end` 和 `trim` 分别去掉开头、末尾和两端连续的 Unicode `White_Space` 标量，按 [Unicode 17.0.0 属性表](https://www.unicode.org/Public/17.0.0/ucd/PropList.txt) 判定。它们返回文本快照，不修改接收者或中间的空白。空串或全为空白的输入返回空串。U+00A0 和 U+3000 是空白；U+200B 和 U+FEFF 不是。

`string` 和 `Bytes` 的 `trim_ascii_start`、`trim_ascii_end` 和 `trim_ascii` 分别只去掉开头、末尾和两端连续的 ASCII 空白，即上述集合中值为 `0x09..0x0D`（含两端）和 `0x20` 的六个字节，包含垂直制表符。遇到其余任意字节即停止，保留内部空白、NUL 和所有非 ASCII 内容。返回值是同类型的快照，不修改接收者；空输入和全 ASCII 空白输入得到空值。`Bytes` 只截取当前只读区间，不解码 UTF-8。

`split_whitespace()` 使用与 `trim` 相同的 Unicode 空白集合，惰性返回由连续非空白标量组成的文本快照，不剔除标点。忽略首尾空白，连续空白之间不产生空字段，空串和全空白串不产生字段。`std.text.SplitWhitespace` 实现 `Iter` 与 `IntoIter`；`next()` 和 `next_back()` 从同一未读区间取出字段，耗尽后均返回 `None`。复制游标后独立读取，修改原文本不影响既有迭代器。

`byte_at` 返回对应 UTF-8 byte，不要求索引位于 scalar 边界；`char_at` 返回对应的完整 Unicode scalar。非负索引达到或超过各自长度时返回 `None`，空字符串的任何非负索引也返回 `None`。两者的负索引始终 panic，包括空字符串；不修改接收者。

`char_at` 从当前字符串或切片的首个标量开始计数，起点为 0。组合标记、NUL 和补充平面字符各占一个位置；例如 `"e\u{301}🍊".char_at(2)` 是 `Some('🍊')`，不能按字素簇或 UTF-8 字节下标解释。

`split_once` 按 `find` 的规则定位第一个完整分隔符，返回 `Some((前段, 后段))`，只去掉这一次命中的分隔符。两段都可以为空，且保留调用时的文本快照。分隔符为空时前段为空，后段是原文本；无匹配时返回 `None`。

区分显式空值和没有分隔符，并保留值中的后续等号，见[拆分设置示例](../guide/getting-started.md#split-setting-once)。

`rsplit_once` 只移除最右边的完整分隔符，保留两侧的文本快照。匹配可以重叠，例如 `"ababa".rsplit_once("aba")` 返回 `Some(("ab", ""))`。空分隔符返回原文本和空串，没有匹配时返回 `None`。

`split` 按从左到右、互不重叠的完整匹配惰性产生文本片段，省略匹配的分隔符，保留首尾和相邻分隔符之间的空片段。非空分隔符未命中时只产生原字符串（即使原串为空）。空分隔符先产生空串，再依次产生每个 Unicode 标量，最后再产生空串。例如 `"茶🍵".split("")` 依次产生 `""`、`"茶"`、`"🍵"`、`""`。

`splitn(limit, separator)` 惰性返回至多 `limit` 项。最后一项保留未切分的余下原文，包括其中的分隔符。例如 `"key=a=b".splitn(2, "=")` 产生 `"key"` 和 `"a=b"`；`split("=").take(2)` 则会丢掉末尾的 `"=b"`。上限为 0 时不产生任何项，为 1 时只产生原字符串，负数上限在调用时立即 panic。空分隔符仍按 Unicode 标量边界切分。

`rsplit(separator)` 从右到左依次选取最右的完整匹配，不重叠，仍保留空项。比如 `"ababa".rsplit("aba")` 产生 `""`、`"ab"`，与先正向切分再倒序取项不同。空分隔符在两端产生空串，中间按相反次序给出原来的 Unicode 标量。`rsplitn(limit, separator)` 使用与 `splitn` 一样的上限规则，最后一项保留未切分的前缀。例如 `"key=a=b".rsplitn(2, "=")` 产生 `"b"` 和 `"key=a"`。

`replace(pattern, replacement)` 按 `split` 相同的规则查找所有不重叠的匹配，用 `replacement` 连接各段。只匹配原输入，不再扫描新插入的内容。空模式在每个 Unicode 标量边界插入一次，包括首尾；空串只有一个边界。未匹配时返回原值。与 `replace_range` 不同，`replace` 返回新结果，不修改接收者。

`replacen(pattern, replacement, limit)` 只替换从左到右的前 `limit` 次非重叠匹配，其余原文不变。例如 `"a:a:a".replacen(":", "::", 1)` 得到 `"a::a:a"`。空模式仍按 Unicode 标量边界匹配。上限为 0 时返回原值；负数上限立即 panic。

`repeat(count)` 将整个字符串按原顺序连接 `count` 次，保留原始 UTF-8 字节。0 次得到空串，1 次保留原值。负数次数或结果字节数超出 `int` 范围时 panic。

`std.text.join(parts: &[string], separator: string) -> string` 按当前切片的顺序连接各项，只在相邻两项之间插入分隔符。空切片返回空串，只有一项时返回该项的快照。空项也占一个位置，例如把 `["甲", "", "乙"]` 用 `"/"` 连接会得到 `"甲//乙"`；空分隔符直接拼接各项。它不修改输入，也不做 Unicode 规范化。结果长度超过 `int` 范围时在分配前 panic，否则按结果的字节数一次准备容量，耗时与项数加结果字节数成线性关系。

`std.text.Split[T]` 和 `std.text.RSplit[T]` 在 T 为 `string` 或 `Bytes` 时同时实现 `Iter` 和 `IntoIter`，每项为 T。迭代器保留源值和分隔符的快照；复制后各自从复制时的位置继续。耗尽后重复调用 `next()` 返回 `None`。

`find` 按 UTF-8 字节精确查找，返回首个匹配起点的**字节偏移** `Some(offset)`，未匹配返回 `None`；`contains` 只判断是否有匹配。空模式总是匹配偏移 0，包括接收者为空时。非空 string 模式的匹配起止点必然是 UTF-8 标量边界；查找不折叠大小写，也不做 Unicode 规范化。

`rfind` 返回所有匹配中最大的起始字节偏移，包含与较早匹配重叠的位置；空模式匹配 `len()`。其余匹配规则与 `find` 一致。查找非空长模式时从末端向前匹配，命中即返回，不必先遍历所有较早的匹配。与 `find` 一样，最坏时间与输入及模式的字节数之和成线性关系，不分配反转副本。

`starts_with`、`ends_with` 按 UTF-8 字节精确匹配前缀或后缀，不折叠大小写，也不做 Unicode 规范化。`strip_prefix`、`strip_suffix` 匹配时只去掉一次，返回剩余部分的 `Some` 快照；不匹配时返回 `None`，即使按待匹配串长度切分会落在多字节字符中间也不会 panic。空串是任意 string 的前缀和后缀，去掉空串返回原值的快照；去掉完整匹配返回 `Some("")`。这四个方法均不修改接收者。

string 不支持单整数 `s[i]`，避免把 byte、Unicode scalar 和用户可见 grapheme 混成同一种索引。`s[a..b]`、`s[a..]`、`s[..b]`、`s[..]` 返回 O(1) COW string 快照；创建快照会 seal backing。

`==`、`Eq`、`Ord` 与 `Hash` 按原始 UTF-8 byte 序列工作，不做隐式 Unicode normalization。比较规范等价文本时，先显式调用 `normalize`。

`normalize` 按 [UAX #15](https://www.unicode.org/reports/tr15/) 返回指定形式的 string，不修改接收者。形式来自 `std.text.NormalizationForm`：`NFD` 做规范分解和规范排序，`NFC` 在此基础上重组；`NFKD` 和 `NFKC` 改用兼容分解，后者同样重组。兼容分解可能抹去原有的格式区分。当前随附的规范化数据为 Unicode 17.0.0。

规范化只读取当前切片的内容，不会与范围之外的字符组合。规范排序在相同规范组合类的标量之间保持原有先后；对结果再次应用同一规范化形式，字节序列不变。

`+` 返回新 string；`+=` 修改左侧 string，并可以复用其 unique backing。string 字面量可以直接引用 sealed 只读镜像数据；第一次修改时分离。

COW 值语义的用法：

```gugu
use std.io.{println}

fn main() {
    let original = "gugu"
    let copy = original
    let modified = copy
    modified.push('!')
    // original 与 copy 仍是 "gugu"；修改 sealed backing 时分离
    println(original, " ", copy, " ", modified)
}
```

<!-- docs-example: output -->
```text
gugu gugu gugu!
```

## 不可变 `Bytes`

`std.text.Bytes` 是不可变、可复制的 byte 快照值。它保存 backing、起始 offset 和长度；复制 Bytes 只共享不可变 backing。它不提供赋值下标、可写切片或转成可写 `&[byte]` 的安全接口。

`Bytes` 实现 `Default` 与 `Clone`。默认构造与 `new()` 相同，得到空快照；显式克隆执行普通值复制，保留当前区间和字节内容，只共享不可变 backing，不重新复制或解码字节。重新绑定任一 Bytes 槽或修改其 thaw 得到的 ByteBuffer 都不改变已复制的快照。

`Bytes` 的 `Eq`、`Ord` 与 `Hash` 只观察当前区间的原始 byte，不比较 backing 地址或起始 offset，也不解码 UTF-8。相等要求长度和各 byte 都相同。排序按无符号 byte 逐项比较，首个不同的 byte 决定顺序；若一方是另一方的真前缀，较短者在前。空序列小于任何非空序列。`Bytes` 实现 `StableHash` 和 `StableOrd`，可直接用作哈希集合与有序集合的键。

```text
struct Bytes

fn new() Bytes
fn copy_from(source: &[byte]) Bytes
fn len(self: &Self) int
fn is_empty(self: &Self) bool
fn is_ascii(self: &Self) bool
fn eq_ignore_ascii_case(self: &Self, other: Bytes) bool
fn trim_ascii(self: &Self) Bytes
fn trim_ascii_start(self: &Self) Bytes
fn trim_ascii_end(self: &Self) Bytes
fn get(self: &Self, index: int) Option[byte]
fn slice(self: &Self, range: Range) Bytes
fn checked_slice(self: &Self, range: Range) Option[Bytes]
fn split_at(self: &Self, index: int) (Bytes, Bytes)
fn find(self: &Self, pattern: Bytes) Option[int]
fn rfind(self: &Self, pattern: Bytes) Option[int]
fn contains(self: &Self, pattern: Bytes) bool
fn split_once(self: &Self, separator: Bytes) Option[(Bytes, Bytes)]
fn rsplit_once(self: &Self, separator: Bytes) Option[(Bytes, Bytes)]
fn split(self: &Self, separator: Bytes) Split[Bytes]
fn splitn(self: &Self, limit: int, separator: Bytes) Split[Bytes]
fn rsplit(self: &Self, separator: Bytes) RSplit[Bytes]
fn rsplitn(self: &Self, limit: int, separator: Bytes) RSplit[Bytes]
fn replace(self: &Self, pattern: Bytes, replacement: Bytes) Bytes
fn replacen(self: &Self, pattern: Bytes, replacement: Bytes, limit: int) Bytes
fn repeat(self: &Self, count: int) Bytes
fn starts_with(self: &Self, prefix: Bytes) bool
fn ends_with(self: &Self, suffix: Bytes) bool
fn strip_prefix(self: &Self, prefix: Bytes) Option[Bytes]
fn strip_suffix(self: &Self, suffix: Bytes) Option[Bytes]
fn copy_to(self: &Self, destination: &[byte]) int
fn iter(self: &Self) BytesIter
fn thaw(self: &Self) ByteBuffer
```

`string.bytes_view()` 创建零拷贝 Bytes，并 seal string backing。之后修改 string 必须分离，Bytes 内容保持稳定。需要可变 byte 存储时使用 `Vec[byte]` 或 I/O 缓冲类型；从任意可写切片构造 Bytes 必须复制，不能让安全代码通过别名修改快照。

`Bytes.find` 与 `Bytes.contains` 只在当前区间内查找原始 byte 子串，不要求合法 UTF-8。首个匹配的偏移相对于当前区间起点；空模式匹配偏移 0，没有匹配则分别返回 `None` 和 `false`。

`Bytes.strip_prefix` 和 `Bytes.strip_suffix` 分别去掉当前区间首尾的一次完整匹配，返回余下的只读区间。按原始字节比较，不要求 UTF-8 字符边界，也不复制内容。空模式匹配任意区间并保留原值；去掉整个区间得到 `Some` 包裹的空区间，未匹配则返回 `None`。

`Bytes.split_once` 返回当前区间内首个分隔符前后的两个只读子区间，不包含该分隔符，也不做 UTF-8 解码。空分隔符返回空区间和原区间；无匹配时返回 `None`。

`Bytes.rfind` 和 `Bytes.rsplit_once` 取当前区间内最右的匹配，也允许重叠。偏移相对于当前区间起点；空模式匹配 `len()`，在此处拆分得到原区间和空区间。没有匹配时两者都返回 `None`。

`Bytes.split` 遵循相同的非重叠匹配和空项保留规则，每项都是原视图内的只读区间。分隔符为空时，首尾仍为空区间，中间逐个产生长度为 1 的 byte 区间，不尝试解码 UTF-8。

`Bytes.splitn(limit, separator)` 最多产生 `limit` 个只读区间，最后一项保留未切分的余下字节。计数规则和负数检查同 `string.splitn`；空分隔符按 byte 切分。

`Bytes.rsplit` 和 `Bytes.rsplitn` 从当前区间右端开始取项。空分隔符在首尾产生空区间，中间逐个返回原始 byte，不尝试解码 UTF-8。`rsplitn` 的最后一项仍按原来的字节顺序保留整个未切分前缀。

`Bytes.replace` 按 `Bytes.split` 的规则替换所有不重叠的匹配，返回不可变的字节快照。空模式在每个 byte 边界插入一次，包括首尾；不要求输入或结果是合法 UTF-8。

`Bytes.replacen(pattern, replacement, limit)` 最多替换前 `limit` 次匹配。空模式按 byte 边界计次，不要求有效 UTF-8。上限为 0 时返回当前区间；负数上限立即 panic。

`Bytes.repeat(count)` 只重复当前视图区间，不解释或修改原始字节。0 次得到空视图，1 次保留原视图。负数次数或结果长度超出 `int` 范围时 panic。

`slice(range)` 返回共享同一不可变 backing 的半开区间快照，区间相对于当前 Bytes，嵌套 slice 仍不复制 byte。必须满足 `0 <= range.start <= range.end <= len()`，否则 panic；空区间合法，byte 边界不要求对齐 UTF-8 字符。`iter()` 返回按索引顺序复制 byte 的迭代器，实现 `Iter[Item = byte]` 和 `IntoIter`，迭代器保留创建时快照，耗尽后的 `next()` 始终返回 `None`。

`BytesIter` 提供固有的 `len() -> int`、`is_empty() -> bool` 和 `get(offset: int) -> Option[byte]`。长度只计算两端之间尚未读取的字节数；`get(offset)` 相对于未读区间的头（下一次 `next()` 的位置）取值，负数或越界偏移返回 `None`。三个查询均为 O(1)，不移动任一端，不解码 UTF-8 或复制 backing。`next()` 与 `next_back()` 缩小同一未读区间，复制游标（包括 `into_iter()`）保留复制时的未读区间并独立推进，借用同一游标槽则共享消费进度。耗尽后长度为零，两端读取和查询均不再产生元素。这与 `Bytes.get(index)` 对原字节视图的查询不同，后者的负下标仍然 panic。

`Bytes` 本身也实现 `IntoIter`，`Item` 为 `byte`。`for b in data` 与 `for b in data.iter()` 均按当前区间从头读取，每次转换创建独立游标，不解码 UTF-8。循环中给原变量重新赋值，不会更换正在遍历的区间。

## 可变 `ByteBuffer`

`std.io.ByteBuffer` 是 string 的二进制同构：短载荷可以内联，堆 backing 处于 coroutine-local Unique 或 Sealed。赋值和按值传参保持独立值语义；真实复制、`freeze`、跨协程发布或写入共享 GC 图会 seal backing，之后修改任一副本时分离。

`ByteBuffer` 实现 `Default` 与 `Clone`。每次默认构造与 `new()` 相同，得到独立的空值，包括泛型默认构造和默认数组各槽。显式 `clone()` 按整个缓冲值执行普通 COW 语义复制，不复制可写切片别名；任一副本的后续写入、追加或清空不改变另一副本及已冻结快照。`Bytes` 与 `ByteBuffer` 因此可用于要求这些 trait 的泛型操作，例如 `std.mem.take` 和集合克隆，不引入不同于普通值语义的所有权规则。

```text
struct ByteBuffer

fn new() ByteBuffer
fn with_capacity(capacity: int) ByteBuffer
fn len(self: &Self) int
fn cap(self: &Self) int
fn is_empty(self: &Self) bool
fn reserve(self: &Self, additional: int)
fn clear(self: &Self)
fn truncate(self: &Self, length: int)
fn get(self: &Self, index: int) Option[byte]
fn set(self: &Self, index: int, value: byte)
fn push(self: &Self, value: byte)
fn extend(self: &Self, source: Bytes)
fn freeze(self: &Self) Bytes
fn split_to(self: &Self, length: int) Bytes
```

`freeze` 创建覆盖当前内容的 O(1) Bytes 快照并 seal backing；ByteBuffer 本身保留内容，下一次修改时分离。`Bytes.thaw` 创建共享同一 sealed backing 的 ByteBuffer，第一次修改时分离。`split_to(n)` 返回前 n byte 的 Bytes，并把 buffer 换绑到剩余区间；越界或负数 panic。

`with_capacity(n)` 创建长度为零、容量至少为 n 的缓冲区；`reserve(n)` 保证容量至少为当前长度加 n，保留已有内容。负容量、负预留量或长度溢出都会 panic。`clear` 保留容量并把长度置零；`truncate(n)` 只缩短长度，n 不小于当前长度时不改变内容，负数 panic。`get(i)` 对非负越界下标返回 `None`，负数 panic；`set(i, value)` 要求下标位于当前内容内。`push` 与 `extend` 追加内容，所有写入都保持既有副本和 Bytes 快照不变。

ByteBuffer 是高吞吐 I/O 缓冲；`Vec[byte]` 仍是通用共享身份集合。从可写 `&[byte]` 或 Vec 构造 Bytes 必须复制，从 ByteBuffer freeze 则不复制。

## Unicode 文本 {#unicode-text}

`std.text` 随工具链携带完整 Unicode 数据：UTF-8/UTF-16 编解码、Unicode scalar 属性、完整大小写、case folding、NFC/NFD/NFKC/NFKD normalization，以及 extended grapheme、word 与 line segmentation。正则表达式不因此进入 std。

```text
struct UnicodeVersion { major: int, minor: int, patch: int }
enum NormalizationForm { NFC, NFD, NFKC, NFKD }

fn unicode_version() UnicodeVersion
fn utf8_decode(source: Bytes) Result[string, EncodingError]
fn utf8_decode_lossy(source: Bytes) string
fn utf16_decode(source: &[u16]) Result[string, EncodingError]
fn utf16_decode_lossy(source: &[u16]) string
fn utf16_encode(source: string) Vec[u16]

fn string.to_lowercase(self: &Self) string
fn string.to_uppercase(self: &Self) string
fn string.case_fold(self: &Self) string
fn string.graphemes(self: &Self) impl IntoIter
fn string.words(self: &Self) impl IntoIter
fn string.lines(self: &Self) impl IntoIter
```

严格 decode 在第一个非法序列处返回包含 byte/code-unit offset 的 EncodingError；lossy decode 以 U+FFFD 替换每个 maximal invalid subsequence。大小写转换采用 Unicode 17.0.0 的完整、与 locale 无关的映射，允许一个 scalar 映射为多个 scalar；小写转换包含 Final_Sigma 上下文规则，case_fold 采用默认完整折叠，不启用 Turkic 特例。三者返回新值，不修改接收者。例如 `"AΣ".to_lowercase()` 得到 `"aς"`，而 `"AΣ'B".to_lowercase()` 得到 `"aσ'b"`：判断词尾时跳过撇号，仍能看到后面的字母。

仅含 ASCII 时，大写只把 `a..z`（含两端）映射到 `A..Z`，小写与默认折叠只做对应的反向映射；其余字节包括 NUL 原样保留。结果不变时可共享原快照，之后修改任一字符串不影响另一方。即使只有末尾是非 ASCII，前面的 ASCII 字母也参与完整的上下文判断，例如 `"AΣ".to_lowercase()` 为 `"aς"`。

UTF-16 编解码不附加或删除 BOM，也不把 U+0000 当作终止符；非 BMP scalar 编码为高、低代理各一个 code unit。严格解码报告首个未配对 surrogate 的 code-unit offset；宽松解码每个未配对 surrogate 替换一个 U+FFFD，保留其后的合法代理对。空输入解码为空 string，空 string 编码为空 Vec。
即使 `0xFEFF` 是切片的第一个码元，也解码为 U+FEFF；解码范围和错误偏移都只相对于传入的切片。
`utf16_encode` 按码元计长并保持标量顺序。例如 31 个 `A` 后接 `🍵`，结果的长度为 33，最后两个码元依次为 `0xD83C` 和 `0xDF75`。

ASCII 与其它字符遵循同一套 Unicode 分段规则。例如 `"a:b 7;8".words()` 产生 `"a:b"`、`" "`、`"7;8"`；`"a\u{301}\r\n".graphemes()` 产生 `"a\u{301}"` 和 `"\r\n"`，不是逐个字节返回。

graphemes 按 UAX #29 返回 extended grapheme cluster，words 按同版本的默认 word boundary 返回全部分段（包括空白和标点），均返回 COW string 快照。lines 按 Unicode 强制换行边界切分，保留终止符，CR LF 作为一个终止符；LF、CR、VT、FF、NEL、LS、PS 均结束当前行，不在末尾终止符后额外产生空行。空 string 的 graphemes/words 为空迭代器，lines 产生一个空行。三种迭代器都固定创建时的文本快照，后续修改原 string 不改变结果。

工具链升级可以升级 Unicode 数据并改变属性、case mapping、normalization 或 segmentation 结果；`std.text.unicode_version()` 返回当前程序使用的数据版本，三个整数字段 `major`、`minor`、`patch` 目前分别是 `17`、`0`、`0`。`gugu version` 报告的是宿主工具链的 Unicode 版本，不可代替程序内查询。string 的默认 Eq、Ord 与 Hash 始终按原始 UTF-8 byte，不随 Unicode 表改变。

## 静态格式化 {#static-formatting}

f-string 的格式说明在编译期解析和类型检查。默认 `{value}` 要求 `Print`；其它格式能力由独立 trait 表达：

```text
trait Debug     { fn debug(self: &Self, out: &Formatter) }
trait Binary    { fn binary(self: &Self, out: &Formatter) }
trait Octal     { fn octal(self: &Self, out: &Formatter) }
trait LowerHex  { fn lower_hex(self: &Self, out: &Formatter) }
trait UpperHex  { fn upper_hex(self: &Self, out: &Formatter) }
trait LowerExp  { fn lower_exp(self: &Self, out: &Formatter) }
trait UpperExp  { fn upper_exp(self: &Self, out: &Formatter) }
```

格式码映射固定为：无格式码 → `Print`，`?` → `Debug`，`b` → `Binary`，`o` → `Octal`，`x` → `LowerHex`，`X` → `UpperHex`，`e` → `LowerExp`，`E` → `UpperExp`。整数、浮点、bool、char、string、Bytes、Option、Result、数组、元组和标准集合由语言或标准库提供适用实现。

格式说明采用 Rust 风格静态子集：fill/alignment、sign、alternate `#`、zero padding、width、precision 和 type code。width 与 precision 可以是编译期整数字面量，或用 `name$` 引用当前作用域中类型为 `int` 的绑定；负动态值是运行时 panic。格式能力不存在、标志与类型不兼容、未知格式码或格式说明未闭合都是编译错误。列宽是最小宽度；字符串需要截断时用文本 precision。参见[用 f-string 对齐报表列](../guide/getting-started.md#format-report-columns)。

标志与类型的兼容规则在推断收敛后按被格式化表达式的类型判定（`&T` 与 `T` 同类）：

- sign（`+`、`-`、空格）与 zero padding `0` 只适用于整数和浮点；
- precision 只适用于浮点（小数位数），以及 `Print` 格式下的 string（按 Unicode 标量截断）；
- `#` 只适用于 `Debug`（逐行缩进的结构化输出）与 `Binary` / `Octal` / `LowerHex` / `UpperHex`（`0b` / `0o` / `0x` 前缀）。

内建实现的输出固定为：整数 `Print` / `Debug` 是十进制并保留负号，进制格式不带负号，`i128` / `u128` 按完整 128 位补码写出，其余整数按 64 位补码写出；浮点 `Print` 不带 precision 时是源类型的最短往返十进制表示，f32 不扩宽到 f64 后再格式化。浮点格式与 Rust 的同类型格式化一致：`Debug` 无 precision 时选择普通小数或科学计数，普通小数形式的整数保留 `.0`；指定 precision 时输出固定的小数位数，零位允许没有小数点。`e` / `E` 是尾数 1 位整数的科学计数，precision 指尾数的小数位数；显式 precision 按精确值舍入，恰好居中时取偶。保留负零；`NaN` 不带符号，`inf` 可带请求的正号，`NaN` / `inf` / `-inf` 不做 zero padding，但仍支持 width、fill 和 alignment。bool 写 `true` / `false`；char 与 string 的 `Debug` 加引号并转义，string 的 `Debug` 不受 precision 截断。数值默认右对齐，文本默认左对齐；zero padding 在符号与 `#` 前缀之后补零。数组用 `[a, b]`、元组用 `(a, b)`、`Option` / `Result` 用 `Some(..)` / `Ok(..)` / `Err(..)` 的结构化 debug 形状。

`std.fmt.Formatter` 只写入当前构建中的 string，不执行 I/O。格式 trait 实现可以调用 Formatter 的文本（`write_str` / `write_char`）、padding（`pad` 用于文本、`pad_integral` 用于带符号与前缀的数字）和结构化 debug（`debug_tuple` / `debug_list` / `debug_map` / `debug_struct`）方法，但不能读取或改变已解析的格式说明；`#` 是否生效由这些方法自行体现。f-string 构建失败只可能是 panic（例如内存耗尽或负的动态计数），不返回领域错误。comptime 域中的 f-string 使用同一套解析、兼容规则与内建实现，见[comptime capability registry](#comptime-capability-registry)。

编译期的内建插值遵循相同规则。常量声明直接以 f-string 初始化时可省略类型，结果为 `string`。字符用 `Print` 时直接写出，`Debug` 时带单引号；字符串的 `Debug` 使用双引号。只转义与当前定界符相同的引号、反斜杠和规定的控制标量。数组和元组即使不写格式说明，也递归保留成员的字符和整数类型。

运行时 f-string 通过普通 trait 调用构建字符串；用户定义的 `Print` 实现与标准库实现使用相同的 `&Formatter` 目标。每个插值先求值一次，再读取该插值的动态 width / precision。`Formatter::new()` 建立空目标，`finish()` 返回当前字符串；每个插值的说明由编译器设置，不由用户格式 trait 修改。当前运行时标准库提供 string、char、bool 与全部整数类型的格式实现，以及 f32 / f64 的 `Print`、`Debug`、`LowerExp`、`UpperExp`；浮点值可直接传给 `print` / `println` 等输出函数。上述文本、padding 和结构化 debug builder 方法均已实现。

unit、元组、定长数组、`Option` 与 `Result` 可直接用于 `print` / `println`、默认插值和 `?` 调试插值。聚合值的 `Print` 与 `Debug` 使用同一结构化表示，内部元素须实现 `Debug`，因此字符串载荷保留引号与转义；仅实现 `Debug` 的用户类型也能作为这些聚合的元素。空 unit、数组与 `Option` 分别输出 `()`、`[]` 与 `None`。嵌套聚合递归使用相同规则，`#?` 使用下述 builder 的缩进语义。用户结构体与枚举本身仍须提供对应格式 trait；缺少实现或聚合元素不满足约束时，在输出调用或插值处报告类型错误，不能延迟成内部 lowering 错误。

结构化 debug API 的签名如下（类型均在 `std.fmt` 中）：

```text
Formatter.debug_struct(self: &Self, name: string) DebugStruct
Formatter.debug_tuple(self: &Self, name: string) DebugTuple
Formatter.debug_list(self: &Self) DebugList
Formatter.debug_set(self: &Self) DebugSet
Formatter.debug_map(self: &Self) DebugMap
DebugStruct.field[T: Debug](self: &Self, name: string, value: &T) &Self
DebugTuple.entry[T: Debug](self: &Self, value: &T) &Self
DebugList.entry[T: Debug](self: &Self, value: &T) &Self
DebugSet.entry[T: Debug](self: &Self, value: &T) &Self
DebugMap.entry[K: Debug, V: Debug](self: &Self, key: &K, value: &V) &Self
```

每种 builder 都有 `pub fn finish(self: &Self)`，返回 unit；`field` / `entry` 返回同一 builder 引用，可链式调用。`finish()` 追加结束定界符，重复调用不再追加；结束后追加条目会 panic。空 struct 只输出名字；空 tuple、list、set、map 分别输出 `Name()`、`[]`、`{}`、`{}`。非空 compact 输出依次为 `Name { field: value }`、`Name(a, b)`、`[a, b]`、`{a, b}`、`{key: value}`，按调用顺序排列；struct 字段名原样输出，map 键经 Debug 格式化。

`{:#?}` 的 `#` 传给用户 `impl Debug` 的目标 Formatter。builder 逐行输出、每层缩进四个空格，非空末条目保留逗号；嵌套子项每个换行后的内容再缩进四个空格。子 Formatter 仅继承 `#` 并以 Debug 格式调用值，不继承父级 width、precision、sign、zero、fill 或 alignment。builder 不对整个结构做 padding。

Formatter 追加文本不复制已有输出；累计追加 n 字节的存储量为 O(n)，`finish()` 线性物化当前内容的独立快照。

`pad` 与 `pad_integral` 的 width 均按 Unicode 标量数计算，不按 UTF-8 字节数计算；后者包括符号、启用的前缀和 digits 的标量数。多字节 fill 每次补一个标量，zero padding 仍在符号与前缀后补 ASCII `0`。

## 集合与 Hash {#collections-and-hash}

`std.collections` 首批稳定提供：

```text
Vec[T]
HashMap[K, V]        HashSet[T]
SecureHashMap[K, V]  SecureHashSet[T]
BTreeMap[K, V]       BTreeSet[T]
Deque[T]
BinaryHeap[T]
LinkedList[T]
BitSet
SmallVec[T, comptime N: int]
```

`SmallMap` 不属于当前版本的稳定 API，也不从 `std.collections` 导出。小规模映射可使用
`HashMap`；需要显式内联容量时，可组合 `SmallVec[(K, V), N]` 并按应用的键规则查找。

预导入的 `HashMap` / `HashSet` 与 `std.collections` 导出的同名类型相同；不需要显式 use 即可构造和使用。

MultiMap 不作为独立标准类型；使用 `HashMap[K, Vec[V]]` 或 `BTreeMap[K, Vec[V]]` 组合，重复值顺序由所选 Vec 明确表达。

Vec、Deque、BinaryHeap、LinkedList、BitSet、SmallVec 和全部 Map/Set 都是共享身份句柄：赋值只复制句柄，通过任一别名修改时，所有别名继续观察同一个逻辑集合。集合内部可以为快照迭代封存并替换 backing；这只改变物理表示，不把集合改成 COW 值语义。

`Vec.new()` 建立空集合，`Vec.from_slice(&[T])` 在线性时间内按顺序复制当前切片的元素，不保留切片本身。之后替换源槽不会修改 Vec，反之亦然；元素仍按各自的传值规则复制；`len()`、`is_empty()`、`get(index:int) -> Option[T]`、`set(index:int,value:T) -> bool`、`push(value:T)` 和 `pop() -> Option[T]` 操作共享集合。负数或越界的 get 返回 None、set 返回 false；空集合 pop 返回 None，其余删除并返回末项；push 超过 int 可表示长度时 panic。`iter()` 和 IntoIter 保存创建时的元素快照；后来通过任一别名 push/set/pop 不改变已有迭代器。`VecIter.next_back()` 从同一快照末端取值，与 next 共享剩余范围。可以前后交替读取，每个位置至多返回一次；复制已部分读取的游标后，两份游标各自推进，耗尽的一端也不能再读到另一端已经返回的元素。Resolver 每次创建独立 Vec，返回后修改它不影响系统解析结果或其它调用。

`Vec[T]::from_fn(n: int, make: F) -> Vec[T]` 要求 `F: Fn(int) T`。它创建独立的新 Vec，按 `0..n` 的下标顺序各调用一次 `make`，把返回值存到对应位置。不要求 `T: Clone` 或 `T: Default`；若返回值是 `None`，仍占一个位置。每次调用生成不同的引用或集合句柄时，各位置保留各自的指向；返回同一值的句柄不会隐式克隆其对象。n 为零时返回空 Vec，不调用 `make`；n 为负数时在调用 `make` 之前 panic。构造按已知长度填充实际元素，不为未使用的槽调用 `make`；若生成器 panic，不再调用之后的下标，也不撤销此前回调的副作用。

`Vec` 和 `SmallVec` 的 `first()`、`last()` 返回首项和末项的 `Option[T]`，不删除元素，也不要求 `T` 实现比较。空集合返回 `None`；若首项本身是空的 Option，则 `first()` 返回 `Some(None)`。当 `T: Eq` 时，`Vec`、`SmallVec` 和 `Deque` 还提供 `contains(value: &T) -> bool`：从头到尾比较，遇到相等的元素立即返回 true，否则返回 false。

要保留顺序时，`Vec`、`SmallVec` 和 `Deque` 都可以用 `insert(index: int, value: T) -> bool` 和 `remove(index: int) -> Option[T]`。在 `0..=len()` 内插入返回 true，原位置起的元素右移；在末尾插入等同于 `push`（队列为 `push_back`）。负下标或大于长度时返回 false。删除已有位置会返回 `Some(原值)`，后续元素左移；位置无效时返回 `None`。两种操作失败时都不修改集合，成功也不调用 `Clone`，不改变已有快照。例如在 `Vec` 的 `[1, 2, 3, 4]` 中删除位置 1，`remove` 留下 `[1, 3, 4]`，`swap_remove` 则留下 `[1, 4, 3]`。

在 `Vec[Option[T]]` 中，插入的 `None` 仍占一个位置，移除它返回 `Some(None)`。扩展或收缩存储时也保留这一点；其他位置上的引用仍指向原来的值。

`Vec` 和 `SmallVec` 都提供 `swap(a: int, b: int) -> bool` 和 `swap_remove(index: int) -> Option[T]`。`swap` 交换两个已有元素，两个下标相同且有效时也返回 `true`。`swap_remove` 删除并返回指定元素，若删除的不是末项，就把末项移到空出的位置，不保证原顺序。任一下标为负或越界时，分别返回 `false` 或 `None`，不改变集合。有效元素自身为 `None` 时，删除结果是 `Some(None)`。这两种操作都不调用元素的 `clone`，别名能看到修改，先前创建的快照保持原顺序。

例如，`[Some(3), None, Some(8)]` 交换下标 0 和 1 后是 `[None, Some(3), Some(8)]`。交换前保存的迭代器仍从 `Some(3)` 开始。交换不改变长度，也不会使仍处于内联状态的 `SmallVec` 迁移到堆存储。

`Vec`、`SmallVec` 和 `Deque` 的 `reverse()` 将元素次序颠倒，不返回新集合。长度不变，原来下标为 i 的元素移到 `len() - 1 - i`。空集合和单元素集合保持不变。所有别名可见新次序，已有快照继续按原次序读取。反转不调用元素的 `Clone`，也不改变引用的指向。

`Vec.extend_from_slice(values: &[T])` 按顺序把切片中的元素追加到当前集合，与逐项 `push` 的结果相同。它按元素的传值规则复制，不保留源槽；空切片不改变集合。所有别名都能看到新内容，之前创建的迭代器仍以原来的长度和顺序读取。追加后长度超过 int 范围时先 panic，不追加部分元素。

`Vec.truncate(n)` 保留前 n 项，丢弃后面的元素，超过当前长度时不填充或扩展；n 为负数时立即 panic，包括空集合。`Vec.clear()` 等价于 `truncate(0)`。两者都不返回元素；所有别名立即观察到新长度，先前的迭代快照仍观察旧内容。

`Vec.resize(n: int, value: T)` 把长度调整为 n。负数立即 panic；缩短时等同于 `truncate(n)`，原有前缀不变。增长时用 `value` 填满新增位置。实参照常求值一次，元素按传值规则复制，不要求 `Clone`，也不调用元素的 `clone`。修改单个位置不影响其它位置，但复制的引用或集合句柄仍指向原对象。所有别名观察到新长度；已有迭代快照不变。

`Deque[T]` 提供 `new`、`from_slice`、`from_fn`、`extend_from_slice`、`len`、`is_empty`、`get`、`contains`、`set`、`insert`、`remove`、`swap`、`swap_remove_front`、`swap_remove_back`、`front`、`back`、`push_front`、`push_back`、`pop_front`、`pop_back`、`reverse`、`truncate`、`resize`、`clear` 与 `iter`。下标从队首开始；查询、写入和空队列弹出沿用 Vec 的 Option/bool 契约。迭代从队首到队尾。`DequeIter.next_back()` 从同一快照的队尾取出元素，与 `next()` 共用剩余区间，可以交替调用。两端都不会重复已取出的元素；相遇后两个方法都持续返回 `None`。从一端连续添加再从另一端逐项取出，得到的顺序与添加顺序相同。弹出时不调用元素的 `Clone`，也不影响先前的快照。

当 `T: Clone` 时，`Deque.clone()` 创建独立的队列。它先捕获原队列的快照，再从队首到队尾对每一项调用一次 `clone`，按原位置保存结果。 根据快照的确定长度直接构造最终页树，不逐批追加并重建已填充页的末端路径。之后向任一队列添加、删除或替换元素不会改变另一个队列；元素内部是否共享仍由元素自己的 `Clone` 决定。普通赋值仍只复制共享句柄。

`Deque.truncate(n)` 保留从队首起的前 n 项，n 大于当前长度时不扩展。截断位置在逆序存放的队首半部内且需保留元素时，只读取要保留的 n 项，按已知长度直接构造保留前缀的最终页树，不逐批追加并重建末端路径。`Deque.resize(n, value)` 缩短时保留同一前缀，增长时从队尾补足新项。二者沿用 Vec 的负长度、别名和快照契约。填充值表达式只求值一次，即使长度不变或缩短也会求值；不会调用元素的 `clone`。到达最大长度后，从任一端追加一项都会在改变队列前 panic。

`Deque.swap(a, b)` 与 `Vec.swap` 使用相同的下标和返回值约定。`swap_remove_front(index)`、`swap_remove_back(index)` 返回指定位置的原值，效果分别等同于先与队首或队尾交换再弹出相应的一端。无效下标返回 `None`，不交换也不弹出。有效的 `None` 元素返回 `Some(None)`。这些操作不调用元素的 `clone`，原有别名看到修改，既有快照不变。

用 `Deque[T]::from_slice(values)` 创建队列时，切片的第一项在队首。`extend_from_slice(values)` 把切片依次追加到队尾，相当于按顺序多次 `push_back`。两者按传值规则复制元素，不保留源槽，也不调用元素的 `Clone`。空切片不增加任何元素；追加后长度超过 int 范围时先 panic。原有别名看到追加结果，已有迭代器仍读取原来的快照。

`Deque[T]::from_fn(n: int, make: F) -> Deque[T]` 要求 `F: Fn(int) T`。它创建独立的新队列，按从队首到队尾的 `0..n` 下标顺序各调用一次 `make`。不要求元素实现 `Clone` 或 `Default`，返回的 `None` 也占一个位置。n 为零时返回空队列，不调用 `make`；n 为负数时在首次调用前 panic。

`BinaryHeap[T: Ord]` 是最大堆，提供 `new`、`from_slice`、`extend_from_slice`、`len`、`is_empty`、`push`、`peek`、`pop`、`push_pop`、`replace_top`、`clear` 与 `iter`；peek/pop 返回最大元素的 Option，空堆返回 None。重复元素分别保留，push/pop 使用 O(log len) 次比较；iter 捕获快照但不承诺排序。

`BinaryHeap[T]` 在 `T: Ord` 时实现 `Default`。`default()` 与 `new()` 一样，每次创建独立的空堆，不构造或比较元素，也不要求 `T: Default`。分别默认构造的堆彼此独立，普通赋值仍只复制共享句柄。

`BinaryHeap[T]::from_slice(values: &[T])` 按传值规则复制切片的全部元素，再用 O(len) 次比较建立最大堆。它不改变源切片的顺序，也不保留源槽；空切片得到空堆。若元素的排序相同，仍保留每个元素，不保证相同排序之间的弹出次序。

`BinaryHeap[T].extend_from_slice(values: &[T])` 保留当前堆的全部元素，再依照相同的排序规则纳入切片内的每一项，重复项不合并。空切片不改变堆；追加后长度超过 int 范围时先 panic，不追加部分元素。追加后，别名读取新的最大值，既有快照仍读取原来的元素。方法按传值规则复制元素，不调用 `Clone`，不保留源槽。已有 n 项、追加 m 项时，比较次数为 O(n + m)；只追加一项时与 `push` 相同。

`BinaryHeap[T].replace_top(value: T) -> Option[T]` 在非空时返回原先的最大元素并纳入 `value`，长度不变。若 `value` 小于其余某项，则新的堆顶是剩余元素中的最大值。空堆返回 `None` 且不插入。非空时只需沿一条堆路径恢复顺序，比较次数为 O(log len)；单元素堆无需比较。等序元素仍分别保留。别名能看到替换结果，既有快照保持原内容。

`BinaryHeap[T].push_pop(value: T) -> T` 返回 `value` 和原堆顶中较大的元素，堆长不变。空堆直接返回 `value`；`value` 严格大于堆顶时只比较一次并返回它，不修改堆。否则返回原堆顶并纳入 `value`，包括两者等序时，此时至多沿一条堆路径恢复顺序。别名观察更新，已有迭代器仍读取先前快照。完整示例见[用堆维护最小的三项](../guide/values-handles.md#bounded-heap)。

`BitSet` 保存非负 int，提供 `new`、`len`、`is_empty`、`contains(value)`、`insert(value) -> bool`、`remove(value) -> bool`、`clear` 与 `iter`。len 是元素数；插入新元素、删除已有元素分别返回 true。负数查询/删除返回 false，插入负数 panic；迭代严格升序且保持创建时快照。迭代只需扫描到快照中最大的成员，不受曾插入又删除的更大键影响；空快照立即结束。耗尽后重复调用 `next()` 仍返回 `None`。Deque、BinaryHeap、BitSet 均实现 IntoIter。

`BitSet` 实现 `Default` 与 `Clone`。`BitSet::default()` 与 `new()` 一样，每次构造独立空集合，包括泛型和数组的默认构造。`clone()` 创建独立的新位集；非空时复制当前位图字及成员数，不逐项重新插入成员。已删除成员不会重新出现。空位集直接创建独立的空位集，成本为 O(1)，不复制曾删除的高键留下的空字，也不改变源集合。两侧的插入、删除及清空互不影响，先前创建的迭代快照仍保留原成员。普通赋值仍只复制共享集合句柄。

`BitSet` 的 `is_subset(&other)`、`is_superset(&other)` 和 `is_disjoint(&other)` 按两侧当前成员判断子集、超集和不相交，不修改任一集合。删除较大键后保留的空字不参与成员关系。相等集合互为子集，空集与任何集合都不相交。

`BitSet.union_with(&other)`、`intersection(&other)`、`difference(&other)` 与 `symmetric_difference(&other)` 分别返回并集、交集、仅左侧含有的成员及恰好由一侧含有的成员。每次操作都创建独立的新 BitSet，不修改任一输入；即使两侧相同或为空，结果的插入、删除和清空也不改变输入或其它结果。既有迭代快照不变，结果的 `len` 按实际成员计数、迭代按升序产生每项一次。实现按 64 位位图字合并，缺失的字视为零，不逐项重插成员：并集和对称差集扫描到两侧最后一个成员都已处理，交集在任一侧处理完最后一个成员时停止，差集在左侧最后一个成员处理后停止。曾删除的末端高位不延长扫描，不在结果中保留末尾空字。

向 `BitSet` 插入远离现有成员的值，只增加该成员。中间跨过的字全部按零处理；在不同字的同一位上增删元素互不影响，已有游标不会读到后来填入的值。

复制已部分读取的 `BitSet` 游标，会保留当前字里未读的成员以及后面的各字。两个副本独立推进。例如集合包含 0、16、17、63、769 时，读完 0 和 16 后复制游标，两个游标都会按顺序读到 17、63、769，即使原集合随后被清空。

`SmallVec[T, N]` 提供与 Vec 一致的 `new`、`from_slice`、`from_fn`、`extend_from_slice`、`len`、`is_empty`、`first`、`last`、`contains`、`get`、`set`、`insert`、`remove`、`swap`、`reverse`、`swap_remove`、`push`、`pop`、`resize`、`truncate`、`clear`、`iter` 与 IntoIter。容量 N 可以为零，第一次超过 N 时迁移全部已有元素；迁移后所有别名仍观察同一集合，先前创建的内联或堆快照保持原内容。复制内联前缀只包含当前长度内的元素，不调用 `clone`。例如 `SmallVec[Option[int], 9]` 里的 `None` 是有效元素，不表示快照结束。

`SmallVec[T, N]::from_fn(n: int, make: F) -> SmallVec[T, N]` 要求 `F: Fn(int) T`。它创建独立的新小向量，按 `0..n` 的顺序对每个下标调用一次 `make`，将结果存到对应位置。n 不超过 N 时保持内联，恰好填满 N 个槽后再追加一项才迁移；n 大于 N 时直接构造最终堆存储，不先填充内联槽再迁移。N 为零时非空结果直接使用堆存储。不要求元素实现 `Clone` 或 `Default`；`None` 仍占一个位置，返回的引用或句柄保留原指向。n 为零时不调用 `make`，为负时在首次调用前 panic。生成器 panic 时停止调用后续下标，不撤销已发生的副作用。

`SmallVec.resize(n, value)` 与 `Vec.resize` 一样，缩短时只保留前缀，增长时按传值规则填充新位置；负长度会 panic。填充值实参只求值一次，不要求元素实现 `Clone`。增长到恰好 N 时仍能使用内联槽；已迁移的集合即使缩回 N 以内，也不再迁回内联存储。

当 `T: Clone` 时，`SmallVec[T, N].clone()` 先保存调用时的活动元素，再按下标顺序各调用一次元素的 `clone`，返回独立的集合。内联的源集合产生内联副本，已经迁移到堆上的源集合产生带独立堆存储的副本，即使此时的长度已不超过 N。普通赋值仍只复制共享句柄。

`SmallVec[T, N]::from_slice(values)` 依次复制切片元素，`extend_from_slice(values)` 追加到当前集合。两者与 Vec 遵循相同的传值规则，不保存源槽；元素本身是引用或共享句柄时仍保留它们的指向。空切片不引起迁移。一次追加超过 N 时保留原有前缀；迁移后即使截短到 N 以下，后续追加也继续使用堆存储。

Map 的普通读取返回 value 的语义副本，不公开会因 rehash、树旋转或紧凑化而失效的普通 `&K` / `&V`：

```text
impl[K: Eq + Hash + StableHash, V] HashMap[K, V] {
    fn new() Self
    fn from_slice(entries: &[(K, V)]) Self
    fn extend_from_slice(self: &Self, entries: &[(K, V)])
    fn len(self: &Self) int
    fn is_empty(self: &Self) bool
    fn clear(self: &Self)
    fn get(self: &Self, key: &K) Option[V]
    fn get_key_value(self: &Self, key: &K) Option[(K, V)]
    fn contains_key(self: &Self, key: &K) bool
    fn with_ref[R, F: Fn(&V) R](self: &Self, key: &K, f: F) Option[R]
    fn for_each_ref[F: Fn(&K, &V) ()](self: &Self, f: F)
    fn insert(self: &Self, key: K, value: V) Option[V]
    fn remove(self: &Self, key: &K) Option[V]
    fn remove_entry(self: &Self, key: &K) Option[(K, V)]
    fn update[F: Fn(V) V](self: &Self, key: &K, f: F) bool
    fn entry(self: &Self, key: K) Entry[K, V]
    fn iter(self: &Self) HashMapIter[K, V]
    fn keys(self: &Self) HashMapKeys[K, V]
    fn values(self: &Self) HashMapValues[K, V]
}

impl[K: Ord + StableOrd, V] BTreeMap[K, V] {
    fn new() Self
    fn from_slice(entries: &[(K, V)]) Self
    fn extend_from_slice(self: &Self, entries: &[(K, V)])
    fn len(self: &Self) int
    fn is_empty(self: &Self) bool
    fn first_key_value(self: &Self) Option[(K, V)]
    fn last_key_value(self: &Self) Option[(K, V)]
    fn floor_key_value(self: &Self, key: &K) Option[(K, V)]
    fn ceiling_key_value(self: &Self, key: &K) Option[(K, V)]
    fn lower_key_value(self: &Self, key: &K) Option[(K, V)]
    fn higher_key_value(self: &Self, key: &K) Option[(K, V)]
    fn pop_first(self: &Self) Option[(K, V)]
    fn pop_last(self: &Self) Option[(K, V)]
    fn clear(self: &Self)
    fn get(self: &Self, key: &K) Option[V]
    fn get_key_value(self: &Self, key: &K) Option[(K, V)]
    fn contains_key(self: &Self, key: &K) bool
    fn with_ref[R, F: Fn(&V) R](self: &Self, key: &K, f: F) Option[R]
    fn for_each_ref[F: Fn(&K, &V) ()](self: &Self, f: F)
    fn insert(self: &Self, key: K, value: V) Option[V]
    fn remove(self: &Self, key: &K) Option[V]
    fn remove_entry(self: &Self, key: &K) Option[(K, V)]
    fn update[F: Fn(V) V](self: &Self, key: &K, f: F) bool
    fn entry(self: &Self, key: K) BTreeEntry[K, V]
    fn iter(self: &Self) BTreeMapIter[K, V]
}

impl[K: Eq + Hash + StableHash, V] Entry[K, V] {
    fn or_insert(self: &Self, value: V) V
    fn or_insert_with[F: Fn() V](self: &Self, f: F) V
    fn and_modify[F: Fn(V) V](self: &Self, f: F) Self
}

impl[K: Eq + Hash + StableHash, V: Default] Entry[K, V] {
    fn or_default(self: &Self) V
}

impl[K: Ord + StableOrd, V] BTreeEntry[K, V] {
    fn or_insert(self: &Self, value: V) V
    fn or_insert_with[F: Fn() V](self: &Self, f: F) V
    fn and_modify[F: Fn(V) V](self: &Self, f: F) Self
}

impl[K: Ord + StableOrd, V: Default] BTreeEntry[K, V] {
    fn or_default(self: &Self) V
}
```

`new` 建立空 Map；`len` 返回键数，`is_empty` 等价于长度为零。键按 Eq 相等或 Ord 比较等价视为同一键。`get` / `contains_key` 只查询；`insert` 在新键时返回 None，在已有键时替换 value 并返回旧值；`remove` 删除已有键并返回旧值，缺失时返回 None 且不改变长度。插入使长度超出 int 上界时 panic。BTreeMap 的查询、插入、删除使用 O(log len) 次键比较；其 `iter` 和 `for_each_ref` 都按键升序访问，每个键恰好一次。

`BTreeMap.insert` 遇到排序等价的键时保留原键，只替换对应的值。例如两个键的比较结果为零，但另有不参与排序的字段，替换后遍历得到的仍是原键。若旧值本身是 `None`，返回 `Some(None)`，与插入新键返回的 `None` 不同。

`HashMap`、`SecureHashMap` 和 `BTreeMap` 的 `from_slice` 创建独立的表；`extend_from_slice` 向已有表写入。两者都按切片顺序逐项调用 `insert`，不要求输入已排序。等价键保留首次存入的实际键，值由最后一次写入决定；哈希相同但不等价的键仍分别保存。空切片不插入条目。即使切片为空，已有表的 `extend_from_slice` 仍是写操作，在同一表的 scoped view 中调用必须 panic；追加对别名可见，已有迭代快照不变。键和值按普通传递规则复制，不保留源切片的槽，也不要求 `Clone` 或 `Default`。`SecureHashMap.from_slice` 使用通常的 `new()` 创建表；向已有表追加时继续使用其原有哈希器。

`HashMap` 和 `SecureHashMap` 都提供 `keys()` 与 `values()`，返回同一持久快照的惰性投影游标 `HashMapKeys[K, V]` 和 `HashMapValues[K, V]`。它们按同一快照的条目遍历次序读取实际保存的键或当前值，不承诺排序，不去重值，不重新哈希或初始化哈希器，也不为未请求的字段产生语义副本。已经取得的游标不受别名替换、删除或清空表的影响；创建与复制游标、`Iter` 与 `IntoIter` 契约见[迭代](traits.md)。两个游标类型从 `std.collections` 导出，不加入 Prelude。

查询和移除也使用排序等价性。`get` 或 `remove` 返回 `Some(None)` 表示找到了值为 `None` 的条目；只有找不到键才返回 `None`。删除只移除命中条目，所有其它键值对和已有迭代器的快照均不变。

Map 和 Set 的 `clear()` 在 O(1) 时间内移除全部条目，不逐个查询或删除键；这也适用于 `SecureHashMap` 和 `SecureHashSet`。所有别名立即观察到空集合。已创建的迭代器继续读取原快照；已取得的 Entry 仍关联同一张表，再次操作时按当前内容判断键是否存在。`clear` 是写操作，遵守与 `insert` 和 `remove` 相同的 scoped view 限制。

SecureHashMap 提供与 HashMap 相同的 value 访问 API、契约和约束。`with_ref` 在 key 存在时对 value 建立 `ScopedRead` view，调用 callback 并返回 `Some` 结果；key 不存在时不调用 callback 并返回 `None`。`for_each_ref` 在一次共享结构访问期间逐项调用 callback，每个键恰好一次，空 Map 不调用 callback，不创建 snapshot，也不复制 K/V。两者都不能在 callback 中修改同一 map：通过任一别名发出的 `insert`、`remove`、`remove_entry`、`update` 与 Entry 写入在 view 内都是 panic，包括缺失键或本不会改变内容的写操作。整个 `with_ref` / `for_each_ref` 调用位于接收者的 view 动态 extent 内；callback 的无 suspend、无 escape 和 safepoint relocation 规则见[函数与闭包](functions.md#scoped-borrowed-view-callback)。

`update` 只在键存在时调用一次 `f`，把当前 value 的语义副本交给它，再以返回值替换槽；存在时返回 true，缺失时不调用 f 并返回 false。`entry` 保存集合身份与键，不锁定当前是否存在；每次 Entry 操作都查询同一共享 Map 的当前状态。`and_modify` 等价于对该键 update 后返回 Entry；`or_insert` 在缺失时插入传入值，否则保留旧值；`or_insert_with` 只在缺失时调用一次 f 生成插入值。后两者返回最终 value 的语义副本。所有 Entry 操作只传入或返回语义副本，不产生集合内部引用。

把 `and_modify` 和 `or_insert` 连用来处理已有计数和首次登记，见[窗口计数示例](../guide/values-handles.md#count-arrivals-by-window)。

当值类型 `V: Default` 时，哈希表的 `Entry.or_default()` 与有序表的 `BTreeEntry.or_default()` 都等价于用 `or_insert_with` 惰性调用 `V::default()`。键已经存在时直接返回现有值，不调用 `default`；缺失时才调用一次，不要求键实现 `Default`。结果仍按值传递，不是指向 Map 槽的引用；若值本身是共享句柄，返回它时保留其指向。

Set 的元素约束与对应 Map 的键约束相同：

```text
impl[T: Eq + Hash + StableHash] HashSet[T] {
    fn new() Self
    fn from_slice(values: &[T]) Self
    fn len(self: &Self) int
    fn is_empty(self: &Self) bool
    fn clear(self: &Self)
    fn contains(self: &Self, key: &T) bool
    fn get(self: &Self, key: &T) Option[T]
    fn is_subset(self: &Self, other: &Self) bool
    fn is_superset(self: &Self, other: &Self) bool
    fn is_disjoint(self: &Self, other: &Self) bool
    fn insert(self: &Self, key: T) bool
    fn extend_from_slice(self: &Self, values: &[T])
    fn remove(self: &Self, key: &T) bool
    fn take(self: &Self, key: &T) Option[T]
    fn iter(self: &Self) HashSetIter[T]
    fn for_each_ref[F: Fn(&T) ()](self: &Self, f: F)
}

impl[T: Ord + StableOrd] BTreeSet[T] {
    fn new() Self
    fn from_slice(values: &[T]) Self
    fn len(self: &Self) int
    fn is_empty(self: &Self) bool
    fn first(self: &Self) Option[T]
    fn last(self: &Self) Option[T]
    fn floor(self: &Self, key: &T) Option[T]
    fn ceiling(self: &Self, key: &T) Option[T]
    fn lower(self: &Self, key: &T) Option[T]
    fn higher(self: &Self, key: &T) Option[T]
    fn pop_first(self: &Self) Option[T]
    fn pop_last(self: &Self) Option[T]
    fn clear(self: &Self)
    fn contains(self: &Self, key: &T) bool
    fn get(self: &Self, key: &T) Option[T]
    fn is_subset(self: &Self, other: &Self) bool
    fn is_superset(self: &Self, other: &Self) bool
    fn is_disjoint(self: &Self, other: &Self) bool
    fn insert(self: &Self, key: T) bool
    fn remove(self: &Self, key: &T) bool
    fn take(self: &Self, key: &T) Option[T]
    fn extend_from_slice(self: &Self, values: &[T])
    fn iter(self: &Self) BTreeSetIter[T]
    fn for_each_ref[F: Fn(&T) ()](self: &Self, f: F)
}
```

Set 的 `insert` 只在新增元素时返回 true，`remove` 只在实际删除时返回 true。`for_each_ref` 恰好访问每个现存元素一次，空 Set 不调用 callback；view 内通过任一别名写同一 Set 必须 panic。BTreeSet 的遍历为升序。三种 Map 与三种 Set 均实现 `IntoIter`；其关联迭代器实现 Iter，Map 的 Item 为 `(K, V)`，Set 为 T，耗尽后继续返回 None。

`HashSet`、`SecureHashSet` 和 `BTreeSet` 的 `from_slice` 创建独立集合，`extend_from_slice` 向已有集合追加元素。两者按切片次序逐项执行 `insert`，不要求输入已排序。等价元素保留最先存入集合的实际元素，包括追加之前就存在的元素；不同但哈希相同的元素仍分别保存。空切片不增加元素。空切片的 `extend_from_slice` 仍受同一集合的 scoped view 写入限制。元素按普通传递规则复制，不保留源切片的槽，也不要求 `Clone` 或 `Default`。在已有集合上追加后，别名能看到新元素，已有迭代快照不变。`SecureHashSet.from_slice` 使用通常的 `new()`；向已有集合追加时继续使用原有哈希器。

`HashMap[K, V]`、`HashSet[T]`、`BTreeMap[K, V]` 与 `BTreeSet[T]` 实现 `Default`。每次调用和各自的 `new()` 一样创建独立的空集合；普通赋值仍共享同一集合。普通哈希集合的键或元素仍须满足 `Eq + Hash + StableHash`，有序集合的键或元素仍须满足 `Ord + StableOrd`。键、元素和映射值都不需要实现 `Default`。

`HashSet`、`SecureHashSet` 和 `BTreeSet` 的 `take(&key)` 删除与查询键等价的元素并返回 `Some(原元素)`。未命中时返回 `None`，不改变集合。所有别名都能看到删除，已有的迭代快照保持不变。即使查询键不存在，`take` 仍是写操作，不能在同一集合的只读 view 中调用。

`get_key_value(&key)` 查到条目时返回 `Some((原键, 当前值))`。Set 的 `get(&key)` 返回 `Some(原元素)`。两者都返回保存内容的语义副本，未命中返回 `None`，可在只读 view 中调用。比如只按编号比较成员时，先插入编号 1、名称为“甲”的键，再用编号 1、名称为“乙”的键更新值，取回的键名仍是“甲”。这同样适用于使用带随机种子的哈希集合。

`HashMap`、`SecureHashMap` 与 `BTreeMap` 的 `remove_entry(&key)` 在删除时一并返回 `Some((原键, 当前值))`，不把查询键当成原键。值本身是 `None` 也算命中；未命中返回 `None` 且集合不变。和 `remove` 一样，已创建的快照不变，别名能看到删除。

#### 集合成员关系 {#set-membership-relations}

对于相同集合类型与元素类型的 `a` 和 `b`，`a.is_subset(&b)` 判断 `a` 的每一项是否都在 `b` 中，等价于 `b.is_superset(&a)`。相等的集合互为子集。反过来，两侧互为子集也说明成员恰好相同，而只有元素数量相同不能推出成员相同。见[签到名单示例](../guide/values-handles.md#compare-check-in-sets)。`a.is_disjoint(&b)` 判断两者是否没有共同元素。空集是任意集合的子集，也与任意集合不相交。`HashSet`、`SecureHashSet` 和 `BTreeSet` 按各自的 `contains` 规则判断，不修改任一集合。

`BTreeMap.first_key_value()` 和 `last_key_value()` 分别返回最小键、最大键与其当前值组成的 `Some((key, value))`；`BTreeSet.first()` 和 `last()` 返回相应的 `Some(key)`。两端按键的 `Ord` 顺序确定，与插入次序无关。空集合返回 `None`。这些查询不删除元素，也不重新比较键；允许在 `for_each_ref` 回调中调用。

`BTreeMap.floor_key_value(&key)` 返回不大于查询键的最大键及其当前值，`ceiling_key_value(&key)` 返回不小于查询键的最小键及其当前值；`BTreeSet.floor(&key)`、`ceiling(&key)` 只返回相应的元素。两边都包含等价键，返回实际保存的键而非查询键。按 `Ord` 的顺序判断；例如键为 `2`、`5`、`9` 时，查询 `6` 的两侧分别为 `5` 和 `9`。一侧没有候选或集合为空时，那一侧返回 `None`，值本身为 `None` 的条目仍算命中。查询沿一条路径，每遇到一个节点只比较键一次，使用 O(log len) 次比较，不改变集合或先前创建的快照。

`BTreeMap.lower_key_value(&key)`、`higher_key_value(&key)` 及 `BTreeSet.lower(&key)`、`higher(&key)` 分别查找严格较小的最大键、严格较大的最小键。比较结果为零的键不会返回。以同一组键为例，查询 `5` 的严格两侧为 `2` 与 `9`，而 `floor` 和 `ceiling` 都会取 `5`。没有等价键时，严格与包含等价键的查询结果一致。这些方法沿用相同的返回值、路径开销和只读语义。

`pop_first()` 和 `pop_last()` 分别移除当前最小、最大的条目并返回它。`BTreeMap` 返回 `Some((key, value))`，`BTreeSet` 返回 `Some(key)`，空集合均返回 `None`。弹出后所有别名立即观察到新长度，已创建的迭代器仍遍历原快照。弹出是写操作，不能在同一集合的 scoped view 中调用。

两端弹出和按键移除可以交替进行，每次操作都以剩余的键为准。例如键为 1、2、3、4 时，先移除 2，再弹出最大键 4，下一次弹出最小键仍会得到 1。重新插入已移除的键视为新增，先前的快照不因此改变。

标准集合的 `iter()` 捕获创建时快照，产生元素的语义副本；Map 的 Item 是 `(K, V)`。Vec、HashMap、HashSet、BTreeMap、BTreeSet 创建迭代器的成本是 O(1)，之后通过任一集合别名插入、删除或替换值都不改变现有迭代器观察的键和值，每个快照元素恰好出现一次；这不递归复制元素内部的共享身份对象。 想保留引用目标当时的值，需要显式取出并另存；参见[保存引用指向的历史数值](../guide/values-handles.md#snapshot-referent-values)。内联 Small 容器和 LinkedList 创建迭代器时分别复制至多 N 个槽和当前全部节点值，以保持相同快照语义；因此它们的迭代器创建成本分别是 O(N) 上界和 O(len)。迭代器与集合可以同时存活，修改集合不会让 `next` panic，也不会让迭代结果弱一致。需要避免大值复制时使用 Map 的 `with_ref`、Map 的 `for_each_ref` 或 LinkedList 的 `for_each_ref`；这些 API 不改变 `iter()` 的 snapshot 语义。

`BTreeMap` 和 `BTreeSet` 的迭代器按键升序产生快照中的成员。复制一个已经读取部分成员的游标，得到相同的未读后缀；推进副本不会消耗原游标。两者都不受后续清空或重新插入影响。

集合返回的快照迭代器本身也实现 `IntoIter`。例如 `for value in queue.iter()` 可以直接遍历队列快照；如果先调用了 `cursor.next()`，再写 `for value in cursor`，循环就从剩余区间开始，不重新读取集合或重置位置。传入循环的是当前迭代器的值副本，原游标的位置不因循环而改变。此规则覆盖 `VecIter`、`DequeIter`、`BitSetIter`、`HashMapIter`、`HashSetIter`、`BTreeMapIter` 和 `BTreeSetIter`，不为用户自定义的 `Iter` 自动补充实现。

`VecIter[T]` 和 `DequeIter[T]` 上的 `len() -> int` 与 `is_empty() -> bool` 只看未读区间，不遍历元素。`get(offset: int) -> Option[T]` 以这个区间的头为 0，按 `next()` 的顺序读取；负数和越界偏移返回 `None`。查询不移动任何一端，也不读取原集合后来写入的元素。`next()` 和 `next_back()` 都会缩小未读区间，复制游标会同时保留两端位置。

`std.iter.Empty[T]` 和 `std.iter.Once[T]` 提供相同的固有游标查询与双向消费方法，未读区间至多一项；Option 与 Result 返回的 Once 游标也遵循这一契约，详见[迭代接口](traits.md)。 `std.iter.RepeatN[T]` 由 `repeat_n(value, count)` 构造，保留一个载荷及剩余计数，不需要提前构建集合或调用载荷的 Clone；支持同样的游标查询、双向消费和普通复制语义。

`Vec`、`SmallVec` 和 `Deque` 提供 `partition_point(predicate) -> int`，谓词对一个元素返回 `bool`。输入须先满足谓词、后不满足；结果是满足谓词的前缀长度，也就是首个不满足项的下标，全部满足时为 `len()`。空区间返回 0，不调用谓词。谓词的结果不构成这样的分区时，结果不保证是分界位置。

查找使用调用开始时的迭代快照。`VecIter` 和 `DequeIter` 也提供同名方法，结果相对于未读区间，不推进游标。查找以二分方式探测，不按遍历顺序回调；非空区间内的谓词调用次数至多为区间长度的二进制位数。`SmallVec` 仍在内联存储时，先复制活动元素以创建快照。快照不深拷贝引用指向的数据。

`binary_search_by(compare) -> Result[int, int]` 在同样的集合和游标上按快照二分查找。`compare` 接收一个元素并返回 `int`。按读取顺序，排在目标前的元素返回负数，相等的返回零，排在目标后的返回正数；不满足这个分区条件时，不保证查找结果。找到时返回 `Ok(首个相等下标)`，否则返回 `Err(保持顺序的插入下标)`。空区间直接返回 `Err(0)`。下标相对于未读区间，查找不推进游标。比较次数至多为区间长度的二进制位数，不会为确认结果再比较一次。

SmallVec 的 N 必须是非负 comptime 整数。其 GC 对象内含 N 个连续内联槽，复制容器仍只复制共享身份句柄；元素超过 N 后溢出到堆 backing，别名、相等、修改和迭代语义不变。N 是调用方明确提供的小规模上界，不是运行时猜测阈值。

LinkedList 的节点是具有稳定 GC 身份且不复用代际的对象。`ListCursor[T]` 绑定 list 身份、node 身份与 node generation；`cursor_front`、`cursor_back`、`insert_before`、`insert_after`、`remove`、`splice_before`、`splice_after` 和 `value` / `update` 都返回 `Result[..., StaleCursor]`，不暴露节点引用。另提供 `for_each_ref[F: Fn(&T) ()](self: &Self, f: F)`：它在一次受保护遍历中直接访问节点值，不创建 snapshot或复制 T；callback 不能结构性修改该 list，且遵守 scoped view 的无 suspend、无 escape 和 relocation 规则。插入和同一 list 内的重排不使既有 cursor 失效；删除节点会使其全部 cursor 变为 stale。把另一 list 的节点 splice 进当前 list 时，目标 cursor 以及两边未移动节点的 cursor 仍有效，绑定到被移动节点旧 list 身份的 cursor 变为 stale。StaleCursor 是普通领域错误，不是 panic 或未定义行为。

`LinkedList.new`、`len`、`is_empty`、`push_front(value)`、`push_back(value)` 构造和访问链表；两种 push 返回新节点 cursor。空链表的 cursor_front/back 返回 Err。`insert_before/after(&position, value)` 返回新节点 cursor；`remove(&position)` 返回删除值；`splice_before/after(&position, &moved)` 移动一个节点并返回它在目标 list 的新 cursor。同一节点向自身 splice 不改变顺序。目标 cursor 必须属于接收 list，源 cursor 可以属于另一 list；无效 cursor 在任何修改前返回 Err。跨 list 移动递增节点代际，因此移动回原 list 也不会使旧 cursor 重新有效。`ListCursor.value()` 返回值副本，`update(fn(T) T)` 替换节点值，`next/previous()` 返回相邻 cursor 的 Option；这三类操作也会检查 stale。更新 callback 使原 cursor 失效时 update 返回 Err。所有写入都拒绝正在 scoped view 中的 list。`iter` 与 IntoIter 按节点顺序产生快照副本。 创建快照时依次复制各节点的值，不要求 `T: Clone`。之后通过游标改值、删除节点或跨链表移动，都不改变已创建的快照。

`LinkedList.front()` 和 `back()` 分别读取首项和末项，返回 `Option[T]`，不移除节点。`pop_front()` 与 `pop_back()` 移除对应节点并返回它的值。这四种操作均为 O(1)，空表返回 `None`；若元素本身为 `None`，读取或移除它返回 `Some(None)`。弹出只使被移除节点的游标失效，不影响相邻游标或已经取得的迭代快照。

`LinkedList.reverse()` 按节点数线性耗时，反转现有链接并交换首尾；空表和单节点保持原状。它不复制元素、不新建或移除节点，也不要求任何元素 trait。别名观察新次序，旧游标仍定位同一节点，并沿新次序读取相邻游标；先前的迭代快照保持原次序。与其它链表写入一样，不能在 `for_each_ref` 的 scoped view 内反转链表。

`LinkedList[T]::from_slice(values: &[T]) -> LinkedList[T]` 创建一条独立链表。`extend_from_slice(values: &[T])` 在现有链表尾部按源切片顺序追加，与依次 `push_back` 一致。两者都按元素的传值规则复制，不保留切片的源槽，也不要求元素实现 `Clone`、`Default` 或比较。元素本身为 `None` 时仍占一个节点。空切片构造空表或不修改现有链表；追加后长度不能用 `int` 表示时在插入前 panic。即使追加空切片，也不能在同一链表的 scoped view 内调用 `extend_from_slice`。追加对别名可见，不使已有游标失效，也不改变先前迭代快照。

`LinkedList[T]::from_fn(n: int, make: F) -> LinkedList[T]` 要求 `F: Fn(int) T`。每次创建独立的新链表，从表头到表尾按下标 `0..n` 依次且恰好各调用一次 `make`，按传值规则尾插结果。即使元素本身为 `None`，也保留为一个节点。不要求元素实现 `Clone`、`Default` 或比较。n 为零时返回空表，不调用 `make`；n 为负数时在调用 `make` 之前 panic。

`LinkedList[T].contains(value: &T) -> bool` 只要求 `T: Eq`。它先按 `iter()` 的规则保存当前节点值的快照，再从表头到表尾比较，第一次相等时返回 `true`。空表或没有相等元素时返回 `false`。元素本身为 `None` 时仍参与比较。查询本身不修改链表、不使游标失效，也不改变已有的迭代快照。首次相等只会省去其后的比较，不会省去创建快照的工作。

当 `T: Clone` 时，`LinkedList[T].clone()` 先捕获调用时的元素快照，再从首到尾对每个元素调用一次 `clone`，按原顺序存入一条独立链表。添加或删除副本中的节点不会改变原链表或使原游标失效。元素自身的复制行为由各自的 `Clone` 定义；普通链表赋值仍只复制共享句柄。克隆空表也会创建独立的空表。

`LinkedList[T]` 实现 `Default`。`LinkedList[T]::default()` 与 `new()` 一样，每次创建独立的空链表，不构造元素，也不要求 `T: Default`。默认构造数组时，各槽的空链表也彼此独立；普通赋值仍只复制共享句柄。

`Deque`、`BinaryHeap` 和 `LinkedList` 的 `clear()` 移除所有元素，不返回元素。所有别名都能看到空集合，之后可以重新插入，先前创建的迭代器仍读取原来的快照。清空队列和堆不逐个弹出元素，也不调用元素的比较方法。清空链表按节点数耗时，使原节点的游标全部失效；其它链表的游标不受影响。在链表的 `for_each_ref` 回调中不能通过别名清空链表。

删除节点时同时解除该节点对元素的持有；保存 stale cursor 不能继续保活已经删除的元素及其资源租约。删除前创建的快照和 remove 返回的值副本仍按普通值生命周期持有元素。

哈希相同不等于键相等。`HashMap` 和 `SecureHashMap` 对哈希相同的键按 `Eq` 区分；替换或删除一个键不影响其它冲突键，也不改变已经创建的快照。`insert` 和 `remove` 返回操作前的值：若 `V` 自身是 `Option[T]`，已有值 `None` 返回 `Some(None)`，与键不存在时返回的 `None` 不同。

HashMap/HashSet 的表示和内存布局不是稳定 ABI，可以随目标指令集和工具链改变。迭代顺序不保证，也可以在不同进程、不同集合和不同工具链间变化。

默认 HashMap/HashSet 使用 FoldHash-fast，seed 由实现选择，允许在不同进程和工具链间变化。它追求整数和 string 键的吞吐，不承诺抵抗能与进程交互并观察行为的 HashDoS 攻击。SecureHashMap/SecureHashSet 使用由 OS CSPRNG 初始化的 SipHash 1-3，供不可信键使用；每次构造取得独立的 128 位密钥，系统随机源失败时报告 panic，禁止退回固定种子。两者分别提供与 HashMap/HashSet 相同的操作、共享身份和快照迭代语义，使用 HashMapIter/HashSetIter；SecureHashMap 的 entry 返回同一 Entry 类型。不能依赖具体 hash 值或迭代顺序。

`std.hash.Hasher` 是预导入的普通名义值类型，公开确定性 FoldHash-fast、显式密钥 SipHash 1-3 与系统随机密钥构造：

```text
impl Hasher {
    pub fn with_seed(seed: uint) Hasher
    pub fn with_keys(first: uint, second: uint) Hasher
    pub fn secure() Hasher
    pub fn write_int(self: &Self, value: int)
    pub fn write_uint(self: &Self, value: uint)
    pub fn write_bool(self: &Self, value: bool)
    pub fn write_char(self: &Self, value: char)
    pub fn write_str(self: &Self, value: string)
    pub fn write_bytes(self: &Self, value: Bytes)
    pub fn finish(self: &Self) uint
}
```

`write_int` / `write_uint` 馈送 64 位小端补码 / 无符号整数；bool 馈送一个 0 或 1 字节，char 馈送 Unicode 标量的 32 位小端值。string 馈送 UTF-8，Bytes 馈送原始字节，两者均先馈送 64 位小端字节长度。所有写入拼成一个字节流；`with_seed(seed)` 构造的 `finish` 等价于 Rust 参照模型对整个流执行一次 FoldHash-fast `FixedState::with_seed(seed)` 写入。重复 `finish` 不改变状态；之后仍可继续写入，下一次 `finish` 覆盖全部新旧输入。空输入也有定义。不承诺此输出跨工具链稳定。

内建 Hash 对不超过 64 位的有符号 / 无符号整数分别调用 `write_int` / `write_uint`（先扩展到 64 位），128 位整数按低、高两个 64 位字馈送；bool、char、string、Bytes 使用对应写入方法，unit 不写入。`TypeId` 用 `write_int` 馈送当前镜像中的 `as_int()`，不把编号或其哈希当作跨镜像标识。元组按字段顺序、定长数组按下标递增顺序递归调用元素的 `Hash`，不额外写入长度；空数组不写入。Option 用 64 位标签 0（None）/ 1（Some）后接载荷，Result 用 0（Ok）/ 1（Err）后接载荷。浮点不满足 Hash。

`with_keys` 对相同输入与密钥产生确定的 SipHash 1-3 输出；`secure` 从 OS CSPRNG 获取两个 64 位密钥。三种构造共享相同的字段馈送编码，`finish` 使用构造时选定的算法且不改变状态；显式种子或密钥构造不会自动增加系统熵。

`std.hash.Hash` 规定值向 hasher 馈送字段的语义顺序，并要求 `a == b` 蕴含 hash 输入相同。HashMap、SecureHashMap 及对应 Set 进一步要求键实现 `StableHash`：键的 Eq 与 Hash 可观察结果不能被任何外部别名改变。BTreeMap/BTreeSet 对称地要求 `Ord + StableOrd`，比较顺序不能被外部别名改变。string、Bytes、Path 与 OsString、标量以及字段全部满足同一稳定约束的值类型由编译器或标准库提供或安全派生这些 marker；插入 COW 键会封存其 backing。Vec、Map、resource 等可变身份句柄不能安全派生。用户只能用 `unsafe impl StableHash` / `unsafe impl StableOrd` 手写其余实现，并承担该类型的稳定性证明，见[接口](traits.md)与[unsafe](unsafe.md)。

默认 FoldHash 与 SipHash 输出都不是持久格式。`std.hash.XxHash3_64` 与 `XxHash3_128` 是算法命名的稳定非密码 hash；相同 byte 输入跨进程与工具链产生相同结果。它们只用于缓存键、测试、分片和非对抗内容摘要，不用于认证、签名或密码存储。

## Adaptive Resource Leasing {#adaptive-resource-leasing}

File、socket、Child、管道、锁守卫以及第三方 FFI 的外部资源都使用同一套自适应资源租约。资源值可以正常赋值、传参、返回和存入容器，不产生 move 错误；所有副本共享一个 `ResourceCell` 和 open/closed 状态。

ResourceCell 是 raw OS handle、open/closed 状态与租约的一份共享逻辑身份；物理 slab、计数器和 GC 交接只见 [GC 元数据](../internals/gc-metadata.md)。其发布语义从仅创建协程可达单向变为 Shared：

- 新资源最初只由创建协程可达；写入 global、channel、async 捕获或其它共享图时，发布操作先建立 happens-before，之后跨协程租约复制与 release 必须线程安全。
- 发布是单向语义状态；实现不能因对象后来只剩一个协程使用而撤销已经建立的共享同步。
- 参数传递、最后使用和相邻租约动作可以由实现合并，但不能改变 open/closed 状态、happens-before 或 release 次数；当前算法见 [GIR/LIR](../internals/gir-lir.md)。
- 最后一个可达租约结束时执行受限 release。显式 `close` 可以更早把共享状态原子地切到 closed。

所有公开资源的 `close()` 必须幂等：第一次成功关闭底层资源，之后返回成功且不重复执行 release。关闭后的其它操作返回具体错误的 `Closed` 变体。自动 release 不能报告错误；需要观察 `flush`、`commit`、`shutdown` 或 `Child.wait` 结果的程序必须显式调用相应方法。

`std.io` 提供组合式 I/O trait。可能阻塞的方法只挂起当前协程，runtime 通过有界 `BlockingBridge` admission 管理操作系统线程：没有 `BridgeCredit` 时不执行系统调用，调用方在等待队列中挂起；取得额度后才进入普通 `ForeignBridge`。`ForeignLeaf` 不得承载可能阻塞的 I/O，`ForeignBridge[DirtyCpu]` 不用于标准库文件操作。

含资源字段的受管值仍按 Adaptive Resource Leasing 保持一次性 release 语义；收集器物理移动不是语言复制，不能因此增加租约。资源只藏在不可达受管容器环中时，release 可以延迟到收集器发现该环；上一周期可达不构成本周期的根，残留扫描队列不得将已失去根的资源重新保活。栈和保存寄存器中的有效强根必须保留其可达资源；文件调用触发或跨越 GC 时，调用边界必须按栈图保存活跃根，并在恢复用户代码时使用收集器修正后的地址。未登记为根的字或已失效的初始化槽不能因残留地址而延长资源寿命。普通局部最后租约仍按[内存与对象模型](memory.md#adaptive-resource-leasing)结束。官方 descriptor 与 resource arena 实现见 [GC 元数据](../internals/gc-metadata.md)。

`MaybeUninit`、union、transmute、arena 批量释放和原始按位复制不能绕过资源租约语义，具体限制见[unsafe 与 intrinsic](unsafe.md)和[内存与对象模型](memory.md)。

## I/O

`std.io` 提供组合式 I/O trait。可能阻塞的方法只挂起当前协程，runtime 操作系统线程可以继续执行其它协程。

```text
trait Read {
    fn read(self: &Self, destination: &[byte]) Result[int, io.Error]
    fn read_cancel(self: &Self, destination: &[byte], cancel: &CancelToken)
        Result[int, io.Error]
    fn read_buffer(self: &Self, destination: &ByteBuffer, limit: int)
        Result[int, io.Error]
    fn read_buffer_cancel(self: &Self, destination: &ByteBuffer, limit: int,
                          cancel: &CancelToken) Result[int, io.Error]
}

trait Write {
    fn write(self: &Self, source: Bytes) Result[int, io.Error]
    fn write_cancel(self: &Self, source: Bytes, cancel: &CancelToken)
        Result[int, io.Error]
}

trait Seek {
    fn seek(self: &Self, from: SeekFrom) Result[uint, io.Error]
}

trait BufRead {
    fn fill(self: &Self) Result[Bytes, io.Error]
    fn consume(self: &Self, count: int)
}

enum SeekFrom {
    Start(uint)
    End(int)
    Current(int)
}
```

```text
enum Error {
    NotFound
    PermissionDenied
    AlreadyExists
    InvalidInput
    InvalidData
    UnexpectedEof
    WriteZero
    Interrupted
    TimedOut
    Cancelled
    Closed
    BrokenPipe
    NotConnected
    ConnectionReset
    ConnectionRefused
    ConnectionAborted
    AddrInUse
    AddrNotAvailable
    NotADirectory
    IsADirectory
    DirectoryNotEmpty
    CrossesDevices
    NotSeekable
    InvalidState
    MessageTooLarge
    Unsupported
    StorageFull
    ReadOnlyFilesystem
    FileTooLarge
    QuotaExceeded
    Other { code: int, source: Option[&Error] }
}
fn Error.message(self: &Self) string
fn Error.source(self: &Self) Option[&dyn Error]
fn Error.kind(self: &Self) Error
fn Error.with_source(self: &Self, cause: Error) Error
```

`Other` 是唯一带载荷的变体；`source` 以受管引用保存同一 `std.io.Error`，不是 `&dyn Error`，从而让递归错误链具有有限的值布局。`kind()` 仅去掉当前错误的来源载荷，不沿来源链查找末端；`Other` 的 `kind()` 仍是 `Other { code, source: None }`。`message()` 只给人读，按变体名固定，不把 `code` 或来源文本拼进去。`source()` 只有 `Other` 且其 `source` 为 `Some` 时返回 `Some(&dyn Error)`，其余返回 `None`。`with_source` 不修改原值：结果是 `Other { code: self.kind 的稳定编号, source: Some(&cause) }`，引用使 cause 在返回后继续存活。稳定编号按上面枚举顺序从 0 开始，`Other` 是 30，与其载荷中的 `code` 无关。错误链必须无环：`with_source` 从传入的 `cause` 开始逐节点检查实际变体的稳定编号，若遇到与 `self.kind()` 相同的编号，或传入链包含超过 8 个节点，返回 `InvalidInput` 而不是构造环；成功结果最多有 8 层来源（含当前错误共 9 个节点）。这个失败本身不再包来源。

组合函数是 `std.io` 的自由函数，不是 trait 默认方法：

```text
fn read_exact[R: Read](reader: &R, destination: &[byte]) Result[(), Error]
fn write_all[W: Write](writer: &W, source: Bytes) Result[(), Error]
fn copy[R: Read, W: Write](reader: &R, writer: &W) Result[uint, Error]
fn read_to_end[R: Read](reader: &R) Result[Bytes, Error]
fn read_to_string[R: Read](reader: &R) Result[string, Error]
fn fill_buffer[R: Read](reader: &R, limit: int) Result[Bytes, Error]
fn write_buffer[W: Write](writer: &W, source: &ByteBuffer) Result[int, Error]
```

`read_exact` 循环 `read`，直到 destination 被填满。中途 `Ok(0)` 返回 `UnexpectedEof`；其它 `Err` 原样返回。已写入 destination 的前缀保留。`write_all` 循环 `write`，每次只把尚未写出的后缀再交给 `write`。`source` 非空且返回 `Ok(0)` 时返回 `WriteZero`；空 `source` 直接成功且不调用 `write`。`copy` 使用 8192 字节内部缓冲，返回成功写出的累计字节。读到 `Ok(0)` 正常结束；写到 `Ok(0)` 且仍有待写字节时返回 `WriteZero`。`read_to_end` 以 8192 为块调用 `read_buffer`，直到 `Ok(0)`，返回 `ByteBuffer.freeze()`。`read_to_string` 调用 `read_to_end` 后做严格 UTF-8 解码。非法序列返回 `InvalidData`，不使用 `with_source`；已读字节不回滚，但失败结果不返回部分 string。`fill_buffer` 把 `read_buffer` 的结果 `freeze` 成 `Bytes`。`limit < 0` panic，`limit == 0` 返回空 `Bytes` 且不调用 `read_buffer`。`write_buffer` 把 `ByteBuffer.freeze()` 交给一次 `write`，因此一次调用只写一个前缀。

`BufRead` 的默认适配也是自由函数，不改 trait 本体。返回的 `Buffered[R]` 实现 `BufRead` 与完整的 `Read`，可以作为泛型实参交给 `read_exact`、`read_to_end`、`copy` 等组合函数：

```text
fn buffered[R: Read](reader: &R, capacity: int) Result[Buffered[R], Error]
struct Buffered[R: Read]
fn Buffered.fill(self: &Self) Result[Bytes, Error]
fn Buffered.consume(self: &Self, count: int)
fn Buffered.read(self: &Self, destination: &[byte]) Result[int, Error]
```

`capacity < 0` 返回 `InvalidInput`；`capacity == 0` 合法，`fill` 每次直接向内部空缓冲读 0 字节并返回空 `Bytes`。`consume` 的 `count < 0` 或大于当前缓冲长度时 panic。`Buffered.read` 先消耗已有缓冲，缓冲空时 `fill`；底层 `Ok(0)` 才向非空目标返回 0。重复 `fill` 不消耗字节、不再次读取底层，先前返回的 `Bytes` 在后续 consume 或补充缓冲后仍保留原快照。

`Buffered.read_buffer` 和 `read_buffer_cancel` 从同一缓冲游标向目标 ByteBuffer 末尾追加至多 limit 字节，最多进行一次底层补充，不为已有缓存另建中间缓冲；负 limit panic，零 limit 立即返回 0，不消耗缓存、不读取底层。空切片的 read 和 read_cancel 同样立即返回 0。非空的取消变体在开始读之前观察 token，已取消时不修改目标、缓存或游标；缓存为空时调用底层的 `read_cancel`，不使用不可取消的 read。底层成功后保留本次读的结果，即使随后观察到取消；底层错误原样返回，不追加未成功读取的字节。所有固有方法及 trait 调用共享同一缓冲状态。

`std.io.BytesReader::new(source: Bytes)` 创建只读字节快照上的值游标，初始 `position()` 为 0。它实现 `Read` 与 `BufRead`，不实现 `Write` 或 `Seek`，也不加入 Prelude。位置按源 Bytes 当前区间内的字节计数，不要求 UTF-8。`fill()` 返回当前位置起的只读后缀视图，不复制底层字节、不改变位置；`consume(count)` 推进位置，负数或超过剩余字节数在修改位置之前 panic。重复读取到末端或填充已耗尽的游标分别返回 0 或空 Bytes。普通值复制产生独立游标位置，对同一游标槽的引用则观察同一位置。源 Bytes 与已返回的后缀视图在进一步读取或消费后仍不变；对源快照 thaw 后的 ByteBuffer 写入也不影响它们。

`BytesReader` 还实现 `Default` 与 `Clone`。`BytesReader::default()` 等价于 `BytesReader::new(Bytes::new())`，位置为 0；默认数组的每个元素都是独立的空游标，`std.mem.take(&reader)` 返回原游标并把该槽重置为空游标。`clone()` 等价于普通值复制，保留同一不可变源 Bytes 区间与精确的当前位置（包括耗尽时的末端位置），不复制底层字节、不解码文本，也不共享游标槽；从任一副本读取或消费不改变另一副本的位置。对同一槽的引用仍观察同一位置。

`BytesReader.read` 写入目标切片前缀，`read_buffer` 直接追加到 ByteBuffer 尾部，不创建中间字节缓冲；返回实际读到的数量并按此推进位置。负 limit panic，空目标或零 limit 立即成功返回 0，不推进位置、不检查取消。非空目标或正 limit 的取消变体在读取前检查 token，即使已到末端，已取消时也返回 `Cancelled`，不修改位置或目标；通过检查后成功的本次读取不会因稍后取消而回滚。这些操作不访问外部资源，不挂起，直接适用于上述 I/O 组合函数。

`Read.read` 成功返回写入 destination 的 byte 数；返回 0 表示 EOF，不能用 EOF error 同时返回部分数据。`read_buffer` 向 ByteBuffer 末尾直接追加至多 limit byte，负 limit panic，并允许实现写入 unique spare capacity；返回 0 同样表示 EOF。`Write.write` 可以成功写入短于 source 的前缀，返回 0 且 source 非空是 WriteZero。已经传输的 byte 不因后续错误回滚。取消发生在操作线性化完成前时返回 `Cancelled`；已经提交给对端或文件系统的 byte 仍然生效。

File、TcpStream、进程 pipe 和内存缓冲实现适用 trait。 `ByteBuffer` 实现 `Write`，可以直接交给 `write_all`、`write_buffer` 和 `copy` 作为写入目标。一次非空写入以 `extend` 将完整 source 追加至当前尾部，返回追加字节数，不改变源 Bytes 或已经冻结的快照；以同一 ByteBuffer 作为 `write_buffer` 的源和目标时，追加的是调用时冻结的内容。普通和可取消的空写入均立即返回 0，不修改缓冲或检查 token。可取消的非空内存写入在开始追加前检查 token，已取消时返回 `Cancelled` 且不修改缓冲；一旦通过检查而开始追加，即保留该次写入的成功结果，不因稍后的取消回滚。它不改变 ByteBuffer 的原有 COW、容量或线程共享契约。`print` / `println` 在格式化后写 stdout；它们不改变 `Print`/格式 trait 为纯文本构建能力的事实。

`print[Ts: Print...](...args: Ts)`、`println`、`eprint` 和 `eprintln` 均返回 `()`。它们按参数顺序用 `Print` 向一个 `Formatter` 追加文本，不插入分隔符；`println` / `eprintln` 最后追加一个 `\n`，所以空参数调用仍写出换行。`print` / `println` 写 fd 1（stdout），`eprint` / `eprintln` 写 fd 2（stderr）。空的 `print()` / `eprint()` 不发起写入。

这些便捷输出函数通过现有 ReportWrite 边界同步写出 UTF-8 字节，短写后继续写剩余部分；返回错误或零字节时静默停止，不重试错误、不 panic，也不返回 I/O 错误。已经写出的前缀保留，剩余文本丢弃。它们不承诺跨协程的整次调用原子性，也不采用上面通用 I/O trait 的挂起协议；需要错误处理或可取消写入的代码应使用 `Write` 等显式 I/O API。

Linux runtime 启动时将进程的 SIGPIPE disposition 设为 SIG_IGN。因此向读端已关闭的 pipe 输出不会因默认 SIGPIPE 动作终止进程；write 返回 EPIPE，以上便捷输出函数按写入错误静默停止。`Command.spawn` 的子进程在 fork 后、execve 前将 SIGPIPE 恢复为 SIG_DFL，不把 runtime 的忽略设置传给目标程序；恢复失败按子进程启动错误返回。Windows 行为不变。

## 取消

`std.sync.CancelSource` 创建共享的 `CancelToken`。取消是显式、幂等和协作式的：

```text
struct CancelSource
struct CancelToken
struct Cancelled

fn new() CancelSource
fn token(self: &Self) CancelToken
fn cancel(self: &Self)
fn is_cancelled(self: &CancelToken) bool
fn check(self: &CancelToken) Result[(), Cancelled]
```

阻塞 I/O、sleep、process wait 和 Join wait 提供接受 token 的变体。默认方法没有隐式 token；丢弃 Join 不取消子协程，`Child.wait_cancel` 也只取消当前等待者，不终止子进程。取消在 safepoint 和已登记的阻塞操作处被观察，返回 `Cancelled`，不是 panic。`cancel` 之前的普通写入与观察到取消的操作建立 happens-before。

尚未完成的 recv/Join 仍然是等待，不产生任何成功值；合法的位值 0 与未完成状态必须可区分。完成后必须保留通道关闭、Join 的位值、managed handle 与 descriptor、panic 等真实结果。挂起操作登记到取消源；正常完成与取消竞争同一个提交点，先提交的结果不能被后到的取消覆盖。完成、取消和错误退出都注销本轮等待，过期的等待节点不得影响复用后的新一轮等待。

## 路径

命令行实参直接用作原生路径的可运行例子，见[把实参原样用作文件路径](../guide/getting-started.md#open-native-path-argument)。

`std.path.OsString` 与 `Path` 是不可变、无损的跨平台值。Linux 与 macOS 保留任意非 NUL byte；Windows 保留合法 UTF-16。Path 的连接、替换文件名、父路径和扩展名操作返回新 Path，不修改原值。任何函数都只做字符串变换，不读取目录、不解析 `.` / `..`、不 canonicalize、不碰 symlink。

`OsString` 与 `Path` 在所有已登记目标上实现 `Default` 与 `Clone`。默认构造得到空原生字符串或以它表示的空相对路径，而非 `.`、工作目录或根路径。显式 `clone()` 与普通值复制一样只共享不可变字节快照，保持原始大小写、分隔符、编码及当前区间，不解码、折叠或规范化内容。重新绑定任一值或修改其字节快照 thaw 后的 ByteBuffer，都不改变其它副本及已存入集合的值。两个 trait 同样适用于泛型默认构造、`std.mem.take` 和集合克隆，不引入文件系统操作。

```text
fn OsString.from_string(value: string) Result[OsString, Error]
#[cfg(any(os = "linux", os = "macos"))] fn OsString.from_bytes(value: Bytes) OsString
#[cfg(os = "windows")] fn OsString.from_bytes(value: Bytes) Result[OsString, UnicodeError]
fn OsString.from_units(value: &[u16]) Result[OsString, Error]
fn OsString.to_bytes(self: &Self) Bytes
fn OsString.to_units(self: &Self) Vec[u16]
fn OsString.to_string(self: &Self) Result[string, UnicodeError]
fn OsString.to_string_lossy(self: &Self) string
fn OsString.len(self: &Self) int
fn OsString.is_empty(self: &Self) bool

fn Path.from_string(value: string) Path
fn Path.from_os(value: OsString) Path
fn Path.as_os(self: &Self) OsString
fn Path.to_string(self: &Self) Result[string, UnicodeError]
fn Path.to_string_lossy(self: &Self) string
fn Path.join(self: &Self, child: Path) Path
fn Path.parent(self: &Self) Option[Path]
fn Path.file_name(self: &Self) Option[OsString]
fn Path.extension(self: &Self) Option[OsString]
fn Path.with_file_name(self: &Self, name: OsString) Path
fn Path.with_extension(self: &Self, extension: OsString) Path
fn Path.file_stem(self: &Self) Option[OsString]
fn Path.components(self: &Self) Vec[OsString]
fn Path.is_absolute(self: &Self) bool
fn Path.is_relative(self: &Self) bool

struct UnicodeError { offset: int }
fn UnicodeError.message(self: &Self) string
fn UnicodeError.source(self: &Self) Option[&dyn Error]
```

`UnicodeError` 属于 `std.path`，不是 `std.text`。`offset` 是原生 code unit 序号。`message()` 固定为 `"invalid unicode"`，`source()` 固定 `None`。`OsString.from_string` 与 `from_units` 的失败使用 `std.io.Error`。

Linux 与 macOS 原生序列是字节，分隔符是 `0x2F`。`from_bytes` 原样保存，包括非法 UTF-8；`from_string` 拒绝含 `0x00` 的 string，返回 `InvalidInput`，否则无损。`from_units` 在 Linux 与 macOS 不可用，返回 `Unsupported`。`to_units` 把每个原始 byte 零扩展成一个 `u16`，不解码 UTF-8。`to_string` 只接受合法 UTF-8，失败 `offset` 是字节序号。
由 `Bytes` 子区间构造的 `OsString` 只转换该区间，不带入前后相邻的字节。例如原始区间 `[0x80, 0xff]` 在 Linux 与 macOS 上返回两个码元 `128` 和 `255`，不插入替换字符。

Windows 原生序列是 UTF-16 code unit，分隔符是 `0x005C` 与 `0x002F`。`from_string` 按 UTF-16 编码且拒绝输入中的 U+0000。`from_units` 拒绝 lone surrogate 与 U+0000，失败 `offset` 是 code unit 序号。`from_bytes` 在 Windows 先按严格 UTF-8 解码，失败返回 `UnicodeError` 而不是 `io.Error`。`to_units` 返回 UTF-16 code unit，补充平面的 scalar 保留为高、低代理项对；不追加 NUL 终止符。即使代理项对跨越转换批次，输出仍保持完整的高、低代理项顺序；尾批只包含实际码元、不补齐。`to_string` 拒绝 lone surrogate。所有目标的 `to_units` 都返回独立的 `Vec[u16]`，修改结果不改变原值；空值返回空 Vec。

传给 Windows 文件系统的 `\\?\C:\…` 与 `\\?\UNC\server\share\…` 扩展长度路径在 UTF-16 边界将 `/` 转为 `\`，保留完整绝对根和 Unicode 内容，不修改原 Path 的文本快照。普通路径保持原分隔符，由 Win32 按普通路径规则解析。因而以 `/文件名` 拼接 `build.out_dir()` 的结果仍可交给 `std.fs`。

`is_absolute`：Linux 与 macOS 以 `/` 开头；Windows 以盘符加冒号加分隔符（`C:\`、`C:/`）或两个分隔符开头。其余都是 relative。`join`：`child` 为 absolute 时返回 `child` 的副本；否则父路径为空直接返回 child，父路径已以分隔符结尾时直接拼接，否则插入一个原生分隔符（Linux 与 macOS `/`，Windows `\`）。
这里数的是解码后的路径分隔符。按[词法规则](lexical.md)，`raw` 中 `\\` 仍表示一个反斜杠，所以 UNC 路径可写作 `raw"\\\\server\share"` 或 `"//server/share"`，`raw"\\server\share"` 则只有一个起始分隔符。

`components` 按分隔符切分，保留空组件，不删除 `.` 或 `..`；首尾与连续分隔符各保留对应的空组件，空路径产生一个空组件。返回独立的 `Vec[OsString]`，替换或增删组件不改变原路径，各组件保留原生编码。`parent` 去掉最后一个组件及其前导分隔符；结果为空或原路径没有分隔符时返回 `None`。根路径（Linux 与 macOS `/`，Windows `C:\` 或 `\\server`）的 parent 是 `None`。`file_name` 是最后一个非空组件；没有时 `None`。`extension` 是最后一个非空组件里最后一个 `.` 之后的部分，且点不能是组件首字符；无点、点在首字符或点在末尾都返回 `None`。`file_stem` 是去掉该扩展名及点后的部分。
空组件同样占据自己的下标。例如 `a//b///c/` 的 `components()` 依次保留 `a`、空、`b`、空、空、`c`、空，共七项。输入是原生字节子区间时只在该区间内切分。

`with_file_name` 替换最后一个非空组件，没有组件时等价于 `join`。`with_extension` 替换最后一个非空组件的扩展名；空 `extension` 只去掉有效的扩展名与分隔点。没有有效扩展名时，非空的新扩展名连同分隔点一起追加，所以 `.env` 和 `file.` 加上 `txt` 后分别是 `.env.txt` 和 `file..txt`。原路径没有非空组件时，`with_extension` 保留原路径。

替换只改变选中组件内的字节，保留原有前缀、重复分隔符和尾部分隔符。例如把 `dir.old//茶.🍊.gg//` 的扩展名改为 `txt`，得到 `dir.old//茶.🍊.txt//`，其词干仍是 `茶.🍊`。Linux 与 macOS 上这些操作也原样保留未替换部分中的非 UTF-8 字节。

相等、`Ord` 与 hash 使用原生 code unit 序列。所有已登记目标的 `Path` 和 `OsString` 实现 `Eq`、`Ord`、`Hash`、`StableHash` 与 `StableOrd`，可以直接作为哈希集合与有序集合的键。Linux 与 macOS 的相等逐 byte 比较，排序按无符号 byte 的词典序，hash 馈送与原始 `Bytes` 区间相同的序列，区分大小写与斜杠，不解码或修复非法 UTF-8。

Windows 的键先把分隔符都规范化为 `\`，再按 UTF-16 code unit 使用随工具链固定的 Unicode 17.0.0 默认简单大小写折叠（CaseFolding 的 C + S，不采用 F 或 Turkic 映射）。每个 BMP 码元独立映射到一个 BMP 码元，补充平面的代理项对原样保留；不作多码元展开或 Unicode normalization。相等与排序采用折叠后的无符号 UTF-16 码元词典序，hash 馈送相同序列的 UTF-16LE 字节（长度前缀与 `Hasher.write_bytes` 一致）。例如 `C:/É` 与 `c:\é` 相等、hash 输入相同，`ß` 与 `SS` 不相等。此规则不调用文件系统、不依赖宿主 locale 或 Windows 大小写表，不保证等价于某个实际卷的文件身份比较。

所有目标上严格前缀排在其扩展前，不删除空组件、`.`、`..` 或尾分隔符。比较与 hash 不改变原始路径快照；由不同 backing 得到的等价路径拥有相同键语义，外部更新由该区间 thaw 得到的 ByteBuffer 不改变已有路径键。不含 U+0000 的 string 在已登记目标上都能无损构造 Path。非 Unicode 路径的 `to_string` 返回错误；日志和 UI 可以显式使用 `to_string_lossy`。

## 文件系统

`std.fs` 只提供以 Path 为入口的薄封装，不公开 Dir capability，也不提供 `atomic_write`、`rename_noreplace` 或其它跨平台组合事务。路径检查与随后使用之间可能发生 TOCTOU；`exists` / metadata 只能用于提示和普通控制流，不能作为授权边界。

最低接口为：

```text
struct File
struct OpenOptions
struct Metadata
struct Permissions
struct DirEntry
struct ReadDir

fn open(path: Path, options: OpenOptions) Result[File, io.Error]
fn read(path: Path) Result[Bytes, io.Error]
fn read_string(path: Path) Result[string, io.Error]
fn write(path: Path, content: Bytes) Result[(), io.Error]
fn metadata(path: Path, follow_symlinks: bool) Result[Metadata, io.Error]
fn exists(path: Path) Result[bool, io.Error]
fn canonicalize(path: Path) Result[Path, io.Error]
fn read_dir(path: Path) Result[ReadDir, io.Error]
fn create_dir(path: Path) Result[(), io.Error]
fn create_dir_all(path: Path) Result[(), io.Error]
fn remove_file(path: Path) Result[(), io.Error]
fn remove_dir(path: Path) Result[(), io.Error]
fn remove_dir_all(path: Path) Result[(), io.Error]
fn rename(from: Path, to: Path) Result[(), io.Error]
fn copy(from: Path, to: Path) Result[uint, io.Error]
fn hard_link(from: Path, to: Path) Result[(), io.Error]
fn symlink(target: Path, link: Path) Result[(), io.Error]
fn read_link(path: Path) Result[Path, io.Error]
```

读取小型 UTF-8 文件并传播错误的完整例子，见[读取一个小文本文件](../guide/getting-started.md#read-small-text-file)。

OpenOptions 显式设置 read、write、append、truncate、create、create_new 与 follow_symlinks；非法组合在 open 时返回 InvalidInput。`OpenOptions.new()` 将前六项设为 false，`follow_symlinks` 设为 true；这些选项是公开 bool 字段。必须至少启用 read、write、append 之一；truncate、create、create_new 要求 write 或 append；append 与 truncate 不可同时启用。create_new 优先于 create，排他创建失败不得截断已有文件。`follow_symlinks = false` 拒绝最终路径分量为符号链接；若需先打开再检查，检查与后续截断必须作用于同一已打开句柄，拒绝链接之前不得执行截断。`create_new` 只保证单次 OS open 的排他创建语义。`write` 等价于 create + truncate + write_all，不承诺崩溃一致性或原子替换。rename、copy、remove_dir_all 的跨文件系统、部分完成、symlink 和平台差异通过具体 io.Error 变体报告，标准库不把多次 syscall 包装成伪原子操作。跨设备 rename 返回 `CrossesDevices`，不隐式退化为复制后删除。多步骤操作在取得临时句柄后失败时仍须执行清理；查询或检查的主错误不被后续清理错误覆盖，临时缓冲也须归还。

File 实现 Read、Write 与 Seek，并提供 metadata、set_len、sync_data、sync_all、try_clone 和幂等 close。File 的一次 read/read_cancel 或 read_buffer/read_buffer_cancel 最多请求 65536 字节；缓冲追加版本的受管临时读取切片长度同样以此为上限，不按超过该上限的 limit 分配。只追加成功读取的前缀，错误不向 ByteBuffer 追加内容。close 的完成必须建立在平台关闭操作已经执行之上；运行时资源耗尽导致关闭操作无法提交时属于 runtime failure，不能伪造成功关闭。值复制共享同一关闭状态与文件位置；关闭一旦被请求，新操作返回 `Closed`，已开始的操作仍须归还操作租约才能执行平台关闭。后续 close 返回已记录的关闭结果（包括错误），不能重复关闭 OS handle；所有用户租约归还且平台关闭完成后，控制存储才可回收。GC 搬迁不得增加或重复释放资源租约；不可达资源值的同一租约最多释放一次，已转发的旧副本不再承担释放责任。`try_clone` 创建独立可关闭的 OS handle，但文件位置仍按宿主 duplicate 语义共享。`copy` 在截断目的文件前比较 device/inode，源与目的指向同一文件时返回 `InvalidInput`；其它错误可能发生在已经复制部分内容之后。目标打开失败仍关闭已打开的源；传输期间短写只重试未写后缀，零写返回 `WriteZero`，任一读写错误立即停止传输并保留已写内容，不回滚或删除目标。清理错误不得覆盖打开、元数据检查、截断或传输的主错误。传输成功后须检查目标关闭结果，关闭失败返回该错误；只有传输与目标关闭均成功才返回复制字节数。

`canonicalize` 在宿主接受路径但初始输出缓冲不足时扩容并返回完整路径，不截断或仅因缓冲不足报错。`read_link` 只从宿主实际返回的有效记录中读取目标；记录截断、名称区间越界或不满足宿主字符单元对齐要求时返回 `InvalidData`，不能把缓冲尾部解释为目标路径。

`Metadata` 提供 `len()`、`is_file()`、`is_dir()`、`is_symlink()`，并公开 `size:uint`、`permissions:Permissions`、`kind:uint`、`modified_seconds:int`、`modified_nanoseconds:uint`、`device:uint`、`inode:uint`。kind 为 0 其它、1 普通文件、2 目录、3 链接；修改时间以 Unix epoch 为基准。`Permissions` 公开 `readonly:bool` 与宿主原始 `native:uint`，不提供跨平台权限设置事务。

ReadDir 实现 `Iter[Item = Result[DirEntry, io.Error]]` 与 `IntoIter`；`next()` 返回 `Option[Result[DirEntry, io.Error]]`，跳过 `.` 和 `..`，顺序不保证。副本共享游标与 EOF，读取串行化；等待游标的读者恢复时必须重新检查关闭状态。关闭请求先禁止新读取，已经取得操作租约的读取结束后才执行底层关闭；尚未取得游标的等待者不能越过关闭状态开始新的原生读取。EOF 后保持 `None`，关闭后读取返回 `Some(Err(Closed))`，即使此前已经到达 EOF 也一样。`DirEntry.path()`、`file_name()` 返回路径与名称快照，后续目录读取或关闭不改变已返回的名称；内部缓冲容量不足不应悄悄跳过尚未交付的目录项。`metadata()` 重新查询且不跟随链接。File、ReadDir 和复制出来的 OS handle 都按 Adaptive Resource Leasing 管理。regular file 和无法由 poller 异步化的文件系统操作经过有界 `BlockingBridge`；worker、system stack、bridge frame、waiter 和排队 payload受 runtime tuning profile 与 memory pressure 约束，队列饱和时挂起调用协程，不创建额外无界 OS thread。

文件操作的原生缓冲、请求状态和资源控制存储必须计入 runtime 管理内存，并与堆、协程栈及 runtime 辅助映射采用相同的平台计费口径。预留地址空间不等于已提交内存；提交失败不增加 committed，复用已提交页不重复计费，文件分类小计不能与总量再次相加。尚未提交给 native worker 的文件请求在观察到取消后须退出 admission 等待并返回 `Cancelled`，不应为了取消等待无关 worker 完成；退出不消耗 worker 额度，剩余等待者的顺序保持不变。取消请求不能提前扣减仍被 native worker 使用的缓冲。确认线程退出的宿主等待失败、或 runtime 持有的线程句柄无法回收时属于 runtime failure；不得将失败当作普通 pending，也不得发布完成并复用请求存储。原生 worker 栈应随实际需求建立，空闲栈可以缓存复用；压力回收必须先确认相应线程已退出且该栈未被新请求取得，不能仅凭取消标志释放。自然退出排空后，已登记的文件原生映射须全部归还，不能仅依靠进程结束回收来掩盖账目残留。

## 网络

`std.net` 稳定提供 IPv4/IPv6 地址、SocketAddr、系统 DNS resolver、TcpListener、TcpStream、UdpSocket，以及目标支持时由 cfg 控制的 Unix domain socket。transport 操作接入 Read/Write、取消和资源租约。TLS、HTTP、WebSocket 与 QUIC 不在 std。

数字地址使用不可变值：`Ipv4Addr.new(a:byte, b:byte, c:byte, d:byte)`、`Ipv6Addr.new(segments:[u16;8])`、`IpAddr.V4/V6` 和 `SocketAddr.new(ip:IpAddr, port:u16)`。IPv4 提供 `octets()`，IPv6 提供 `segments()`；SocketAddr 提供 `ip()`、`port()`。四种类型均提供 `parse(string)` 与 `to_string()`，解析失败为 `ParseError.InvalidAddress` 或 `InvalidPort`。IPv4 必须恰好四段十进制，除单独的零外不接受前导零；IPv6 接受一次 `::` 压缩和末尾 IPv4，输出使用小写十六进制，压缩第一个最长且长度至少为二的零段。SocketAddr 的 IPv6 始终带方括号；数字解析不调用 resolver，不接受空白、符号、NUL、非 ASCII、zone name 或端口溢出。地址携带数值 `scope_id` 的 IPv6 可由 `SocketAddr.scoped(ip:Ipv6Addr, port:u16, scope_id:u32)` 构造，`scope_id()` 可查询；文本使用 `%` 后的十进制接口编号。

这四种数字地址实现 `Eq`、`Ord`、`Hash`、`StableHash` 与 `StableOrd`，可直接作为哈希集合和有序集合的键。IPv4 的排序按四个无符号 byte、IPv6 按八个无符号 u16 的词典序；`IpAddr.V4` 排在 `IpAddr.V6` 之前，IPv4-mapped IPv6 仍是独立的 IPv6 值，不与对应 IPv4 相等。SocketAddr 按 IP 地址、端口、scope_id 依次比较，三者都参与相等和 hash；未提供 scope 时等价于数值零。Hash 按[派生规则](traits.md)馈送数值字段和枚举变体标签，不以输入文本、内存地址或填充字节为身份。同一数值地址的不同合法文本写法相等且 hash 一致，修改 IPv6 构造所用的数组或 `octets()` / `segments()` 返回的数组副本，不改变已有地址和集合中的键。

`ResolveError` 区分 `InvalidHost`、`InvalidPort`、`NotFound`、`TemporaryFailure`、`Cancelled`、`System(io.Error)` 与保留原始系统 resolver 码的 `Other(int)`。无地址的成功系统响应映射为 `NotFound`。Unix `AddressError` 区分 `Empty`、`Nul`、`TooLong`；Linux 与 macOS 路径保留原始字节，Windows AF_UNIX 路径使用 UTF-8。Linux/Windows 的 `sun_path` 容量为 108 字节，macOS 为 104 字节；末尾 NUL 占一字节，因而路径分别最多 107 与 103 字节。地址构造不访问文件系统。

系统库按实际可达的内建功能加入链接输入：Linux 的系统 Resolver 自动登记目标工具链的 libc、pthread 符号与动态解释器，数字地址解析及 bind 不引入这些依赖；Windows 的网络操作按需登记 Winsock 系统 DLL。不探测编译宿主的库或配置，导入身份、顺序与目标解释器均参与编译缓存身份。

```text
trait ToSocketAddrs {
    fn socket_addrs(self: &Self) Result[Vec[SocketAddr], net.ResolveError]
    fn socket_addrs_cancel(self: &Self, cancel: &CancelToken)
        Result[Vec[SocketAddr], net.ResolveError]
}

struct Resolver
fn Resolver.system() Resolver
fn Resolver.resolve(self: &Self, host: string, port: u16)
    Result[Vec[SocketAddr], net.ResolveError]
fn Resolver.resolve_cancel(self: &Self, host: string, port: u16,
                           cancel: &CancelToken)
    Result[Vec[SocketAddr], net.ResolveError]

struct ConnectOptions {
    pub timeout: Option[Duration]
    pub cancel: Option[CancelToken]
}

fn TcpStream.connect[T: ToSocketAddrs](target: T)
    Result[TcpStream, net.ConnectError]
fn TcpStream.connect_with[T: ToSocketAddrs](target: T, options: ConnectOptions)
    Result[TcpStream, net.ConnectError]
```

SocketAddr、`&[SocketAddr]` 与 string 实现 ToSocketAddrs。string 使用 `host:port`，IPv6 literal 必须写成 `[addr]:port`；host 只接受 ASCII DNS name 或数字地址，空 host、无效端口、NUL 和非 ASCII 名称返回 ResolveError。Unicode 域名必须由调用方先用生态包显式转换为 IDNA A-label。string 目标和 Resolver 都调用系统 resolver；std 不维护第二层 DNS cache，而尊重系统配置、hosts 文件、search domain 与系统缓存。Resolver 返回系统排序的地址快照；取消只停止等待并忽略迟到结果，不能保证宿主 resolver 已中止内部工作。

TcpStream.connect 对单个 SocketAddr 只发起一次连接；对多个地址和 string 解析结果执行固定的 Happy Eyeballs v2 双栈竞速。它保持每个地址族内部的 resolver 顺序并交错 IPv6/IPv4：首个候选立即开始，后续候选间隔 250 ms；当前尝试出现确定性硬失败时立即开始下一候选。第一个成功连接原子获胜并取消其它尝试。ConnectOptions.timeout 是包括 DNS 与全部连接尝试的总时限；None 表示不设 std 时限。全部失败时 ConnectError 保留按启动顺序排列的 `(SocketAddr, io.Error)`，DNS 失败和总超时是独立变体。

对回环地址的连接遵守相同规则：解析与连接协程共享各自的完成状态，返回的成功流持有有效 socket 租约；连接失败返回 `ConnectError`，等待连接完成期间也不能因网络事件处理或资源交接终止进程。

服务端不复用 ToSocketAddrs：`TcpListener.bind` 只接受一个已经确定的数字 SocketAddr，避免域名或地址列表只监听首个成功地址却被误认为覆盖全部地址。监听多个地址时，调用方必须逐个 bind，并在任一失败时自行关闭已经创建的 listener。
仅调用 `socket_addrs()` 也可以独立使用系统解析服务。返回的地址是值副本；归还系统地址列表不影响结果，正常退出无需额外创建或关闭 socket。

```text
enum Ipv6BindMode { V6Only, DualStack }

struct BindOptions {
    pub backlog: int
    pub reuse_address: bool
    pub ipv6_mode: Ipv6BindMode
}

fn BindOptions.new() BindOptions

struct DatagramBindOptions {
    pub reuse_address: bool
    pub ipv6_mode: Ipv6BindMode
}

fn DatagramBindOptions.new() DatagramBindOptions
fn UdpSocket.bind(address: SocketAddr, options: DatagramBindOptions)
    Result[UdpSocket, io.Error]
fn TcpListener.bind(address: SocketAddr, options: BindOptions)
    Result[TcpListener, io.Error]
fn TcpListener.accept(self: &Self) Result[(TcpStream, SocketAddr), io.Error]
fn TcpListener.accept_cancel(self: &Self, cancel: &CancelToken)
    Result[(TcpStream, SocketAddr), io.Error]
```

TcpListener 的 accept 等待者进入同一 FIFO 等待队列；允许任意数量的并发 accept，每个已建立连接只交付给队首的一个仍有效等待者。取消只移除该等待者，不关闭 listener，也不消耗其它等待者的名额；没有等待者时连接留在内核 backlog。已交付的 TcpStream 与 listener 独立，关闭 listener 不影响它们。listener `close()` 在 ResourceCell 建立关闭线性化点，停止新的 accept，唤醒全部等待者返回 Closed，并关闭内核 backlog 中尚未交付的连接；该操作幂等。

```text
fn TcpListener.local_addr(self: &Self) Result[SocketAddr, io.Error]
fn TcpListener.close(self: &Self) Result[(), io.Error]
fn TcpStream.local_addr(self: &Self) Result[SocketAddr, io.Error]
fn TcpStream.peer_addr(self: &Self) Result[SocketAddr, io.Error]
fn UdpSocket.local_addr(self: &Self) Result[SocketAddr, io.Error]
fn UdpSocket.peer_addr(self: &Self) Result[SocketAddr, io.Error]
```

local_addr 与 peer_addr 返回值类型的地址快照，不返回底层 sockaddr 的借用。listener、已连接 TCP stream 与已绑定 UDP socket 的 local_addr 成功；未连接 UDP socket 的 peer_addr 返回 NotConnected。TcpStream 的 peer_addr 在 connect 成功后固定；UDP 的 peer_addr 只在 connected 模式成功后存在。

UDP 同时提供无连接与 connected 两组明确不同的操作：

```text
fn UdpSocket.connect(self: &Self, peer: SocketAddr) Result[(), io.Error]
fn UdpSocket.disconnect(self: &Self) Result[(), io.Error]
fn UdpSocket.send(self: &Self, source: Bytes) Result[(), io.Error]
struct DatagramRecv { pub len: int, pub truncated: bool }
fn UdpSocket.recv(self: &Self, destination: &[byte])
    Result[DatagramRecv, io.Error]
fn UdpSocket.recv_cancel(self: &Self, destination: &[byte],
                         cancel: &CancelToken) Result[DatagramRecv, io.Error]
```

`connect(peer)` 是 UDP endpoint 的共享状态转换，不建立 TCP 连接；成功后 send 只发给 peer，recv 只接收 peer 的 datagram，来自其它来源的 datagram 按内核 connected-UDP 语义过滤。send/recv 与 send_to/recv_from 互斥：connected 期间调用无连接操作返回 InvalidState，disconnect 成功后才恢复；未 connected 时调用 send/recv 返回 NotConnected。connect、disconnect 与收发各有线性化点，已经在线性化点提交的操作使用旧状态，之后的操作使用新状态。connected UDP 的 peer_addr 返回当前 peer；disconnect 后再次返回 NotConnected。

UdpSocket 的 close 在收发与 connect/disconnect 控制队列中建立关闭线性化点，唤醒全部等待中的收发和控制操作返回 Closed；已经在线性化点提交的 datagram 不回滚，之后的调用返回 Closed。close 幂等，所有共享别名观察同一个状态。

Darwin 无法保留具体的本地 IP 绑定时，`disconnect` 返回 `Unsupported`，不改变已绑定的地址、端口或已连接的 peer。绑定通配地址的 UDP socket 断开后恢复通配地址，保留原本地端口。

Darwin 的原生 datagram connect/disconnect 失败也可能改变 peer；之后的收发模式以系统确认的 peer 状态为准。例如，重新 connect 失败且系统已移除原 peer 时，仍返回 connect 错误，但恢复无连接收发。

BindOptions.new 固定产生 backlog 1024、reuse_address true、Ipv6BindMode.V6Only。backlog 必须大于 0，宿主内核可以向下钳位；端口 0 请求系统分配端口，并可由 local_addr 查询。reuse_address 只抽象“前一个已关闭 listener 的地址可及时重绑”，不允许两个活 listener 共享同一地址；语义不同的 SO_REUSEPORT 不在 std。ipv6_mode 对 IPv4 地址无作用；DualStack 请求 IPv4-mapped IPv6，平台不支持时返回 Unsupported，不能静默退化为 IPv6-only。UdpSocket.bind 使用不含 backlog 的 DatagramBindOptions，并采用相同 reuse_address 与 ipv6_mode 语义。

TcpStream 允许一个进行中的读与一个进行中的写并行；同方向的多个操作按到达 socket 状态机的顺序排队，不能交错分配同一批 byte。`split()` 返回 TcpReadHalf 与 TcpWriteHalf，它们和原 TcpStream 共享同一 ResourceCell、TCP endpoint、timeout 状态与关闭状态，不复制 OS handle。任一别名 close 都关闭整个 endpoint；只丢弃某个 half 只释放该 lease，最后 lease 才自动关闭。

```text
enum Shutdown { Read, Write, Both }

fn TcpStream.shutdown(self: &Self, direction: Shutdown) Result[(), io.Error]
fn TcpReadHalf.shutdown(self: &Self) Result[(), io.Error]
fn TcpWriteHalf.shutdown(self: &Self) Result[(), io.Error]
```

方向关闭状态由同一 ResourceCell 的全部 stream/half 共享。Shutdown.Read 在单一线性化点标记读方向关闭：已经取得 byte 的 read 可以返回该批数据，仍在等待和未来的 read 被唤醒并成功返回 0（EOF）。Shutdown.Write 排在写方向队列中先前操作之后；它在这些操作已经提交的 byte 之后发送 FIN，排在其后的 write 返回 BrokenPipe。Both 组合两种效果。重复关闭同一方向必须成功，屏蔽 Linux/macOS 重复 shutdown 差异；整个 endpoint 已 close 后调用仍返回 Closed。对端 FIN 同样使 read 返回 0。丢弃 ReadHalf/WriteHalf 只释放 lease，不隐式半关闭；FIN 必须由显式 shutdown 或整个 endpoint 的 close 产生。

TcpStream 与 UdpSocket 提供 `set_read_timeout(Option[Duration])`、`read_timeout()`、`set_write_timeout(Option[Duration])` 和 `write_timeout()`；TcpListener 对应提供 accept timeout。timeout 是所有别名共享的 socket 状态。每个操作开始时捕获相应 timeout，之后修改只影响后来开始的操作；None 表示无限等待。到期返回 io.Error.TimedOut，不关闭 socket，也不取消已经在线性化点提交的 byte。read_cancel/write_cancel 仍使用逐操作 CancelToken，并同时服从捕获的 socket timeout；先被观察者决定结果。一次 primitive 在超时前已有进度就成功返回该次 byte 数，后续调用再观察剩余状态。

socket option 只公开类型化、跨目标有明确语义的子集：

```text
struct InterfaceIndex(pub u32)
struct KeepAliveConfig {
    pub idle: Option[Duration]
    pub interval: Option[Duration]
    pub count: Option[int]
}

fn TcpStream.set_nodelay(self: &Self, enabled: bool) Result[(), io.Error]
fn TcpStream.set_keepalive(self: &Self, value: Option[KeepAliveConfig])
    Result[(), io.Error]
fn TcpStream.set_ttl(self: &Self, hops: u32) Result[(), io.Error]
fn TcpStream.set_recv_buffer_size(self: &Self, bytes: int) Result[(), io.Error]
fn TcpStream.set_send_buffer_size(self: &Self, bytes: int) Result[(), io.Error]

fn UdpSocket.set_broadcast(self: &Self, enabled: bool) Result[(), io.Error]
fn UdpSocket.set_ttl(self: &Self, hops: u32) Result[(), io.Error]
fn UdpSocket.set_recv_buffer_size(self: &Self, bytes: int) Result[(), io.Error]
fn UdpSocket.set_send_buffer_size(self: &Self, bytes: int) Result[(), io.Error]
fn UdpSocket.set_multicast_loop(self: &Self, enabled: bool) Result[(), io.Error]
fn UdpSocket.set_multicast_ttl(self: &Self, hops: u32) Result[(), io.Error]
fn UdpSocket.join_multicast(self: &Self, group: IpAddr,
                            interface: Option[InterfaceIndex]) Result[(), io.Error]
fn UdpSocket.leave_multicast(self: &Self, group: IpAddr,
                             interface: Option[InterfaceIndex]) Result[(), io.Error]
```
每个 setter 都有同名去掉 set_ 前缀的 getter；buffer getter 返回内核实际采用的大小，而不是请求值。nodelay 默认 false，keepalive 默认 None；KeepAliveConfig 中 None 表示该字段使用系统默认，count 必须大于 0。普通 IP ttl/hop-limit 必须是 1..255，multicast ttl 允许 0..255，buffer size 必须大于 0。某目标不能表达所请求配置时返回 Unsupported，不能静默忽略字段。std 不公开 level/name/Bytes 形式的 raw setsockopt，也不公开会让自动 close 阻塞或丢弃未确认数据的 linger；目标特有选项通过 FFI 或生态 package 使用。

```text
struct DatagramRead {
    pub len: int
    pub source: SocketAddr
    pub truncated: bool
}

struct DatagramPacket {
    pub data: Bytes
    pub source: SocketAddr
}

fn UdpSocket.recv_from(self: &Self, destination: &[byte])
    Result[DatagramRead, io.Error]
fn UdpSocket.recv_from_cancel(self: &Self, destination: &[byte],
                              cancel: &CancelToken)
    Result[DatagramRead, io.Error]
fn UdpSocket.recv_packet(self: &Self, max_len: int)
    Result[DatagramPacket, io.Error]
fn UdpSocket.recv_packet_cancel(self: &Self, max_len: int,
                                cancel: &CancelToken)
    Result[DatagramPacket, io.Error]
fn UdpSocket.send_to(self: &Self, source: Bytes, target: SocketAddr)
    Result[(), io.Error]
```

recv_from 每次消费恰好一个 datagram。若 destination 太小，len 等于实际写入长度且 truncated 为 true；尾部被丢弃，绝不静默伪装成完整报文。零长度 datagram 返回 len 0、truncated false。recv_packet 分配恰好容纳完整 datagram 的 Bytes；max_len 为调用方给出的分配上界，负值 panic，报文超过上界时消费该报文并返回 MessageTooLarge。send_to 要么提交整个 datagram 并返回 `Ok(())`，要么返回错误，不报告字节数或短写。若将成功载荷用于默认字符串插值，按普通 unit 的 `Print` 规则输出 `()`。UdpSocket 与 TcpStream 一样允许一个接收方向操作和一个发送方向操作并行，同方向请求按状态机到达顺序排队。

`recv` 与 `recv_cancel` 返回 `DatagramRecv { len, truncated }`；len 是写入 destination 的 byte 数，每次恰好消费一个来自 connected peer 的 datagram，截断与零长度报文规则和 recv_from 相同。connected UDP 不提供来源地址，因为 peer 已固定。

`ConnectOptions.new()` 默认 timeout 与 cancel 都是 None。`ConnectError` 为 `Resolve(ResolveError)`、`TimedOut`、`Cancelled`、`Failed(Vec[(SocketAddr, io.Error)])`；空候选列表返回空的 Failed，单地址失败也以该列表保留具体地址与错误。

Unix domain socket 的稳定地址面只接受文件系统 Path：

```text
struct UnixAddr
struct UnixListener
struct UnixStream

fn UnixAddr.from_path(path: Path) Result[UnixAddr, net.AddressError]
fn UnixListener.bind(address: UnixAddr) Result[UnixListener, io.Error]
fn UnixStream.connect(address: UnixAddr) Result[UnixStream, io.Error]
```

这些类型在所有已登记的 Linux、macOS 和 Windows 目标上提供，不因指令集架构而隐藏。Linux 与 macOS 另提供 UnixDatagram，Windows 目标不承诺 datagram。

UnixStream 的 `connect_with(UnixAddr, ConnectOptions)` 使用单地址连接时限与取消，不产生 DNS 请求。UnixListener 的 `accept/accept_cancel` 返回 `(UnixStream, Option[UnixAddr])`；Unix stream/listener 的 `local_addr` 与 stream 的 `peer_addr` 返回 `Option[UnixAddr]` 地址快照，未命名 endpoint 为 None，不伪造空 Path。`split()` 返回共享同一 ResourceCell 的 UnixReadHalf/UnixWriteHalf，分别实现 Read/Write，具有与 TCP half 相同的 close、shutdown 和相应方向 timeout 方法。各目标的 listener 提供 `set_accept_timeout` 与 `accept_timeout`，timeout getter 返回 `Result[Option[Duration], io.Error]`，已关闭资源返回 Closed。

Linux 与 macOS 的 UnixDatagram 提供 bind、connect/disconnect、send/send_to、recv/recv_from、recv_packet、对应逐操作取消版本以及读写 timeout、local/peer addr 和 close。connected recv 返回 DatagramRecv；无连接 recv_from 返回 `UnixDatagramRead { len:int, source:Option[UnixAddr], truncated:bool }`，recv_packet 返回 `UnixDatagramPacket { data:Bytes, source:Option[UnixAddr] }`。来源未命名时为 None；报文消费、截断、连接模式与错误规则和 UDP 相同。UDP 与 UnixDatagram 的发送取消方法为 `send_cancel(source, cancel)` 与 `send_to_cancel(source, target, cancel)`。TCP/Unix half 的 read_buffer 也实现 Read trait 的缓冲追加与负上限 panic 规则。

地址含 NUL 或超过宿主 sockaddr 上限时返回 AddressError。bind 不自动删除已有路径，close 也不 unlink socket 文件；清理必须显式调用 std.fs。Linux abstract namespace、ancillary data、文件描述符传递与 peer credentials 不在首批稳定 std，需走 FFI 或生态 package。Unix stream/listener 的阻塞、取消、timeout、方向关闭和 Adaptive Resource Leasing 与 TCP 对应接口相同。

## 进程与 shell

`std.process.Command` 只接受 executable + argv，不经过 shell；Stdio 可设为 inherit、null、pipe 或已有 File。Child 提供 stdin/stdout/stderr、wait、wait_cancel、try_wait、kill、detach、id 与幂等 close。Command.spawn 在一个线性化点捕获全局 OS 环境和 runtime 虚拟 cwd，再应用 builder 上的 env/remove_env/cwd 覆盖。

`process.Error` 与 `env.Error` 均直接重导出 `std.io.Error`。Command 的副本共享 builder 身份；spawn/output 在入口复制配置，`arg` 与批量 `args` 保持追加顺序，同名 env/remove_env 以最后一次调用为准。Linux 名称按 byte 比较，Windows 使用系统 ordinal ignore-case 比较。

executable 是 Path，不搜索 PATH、不补扩展名、不解释 shell。相对 executable 基于本次子进程 cwd；相对 cwd 覆盖基于捕获的虚拟 cwd。空 executable、NUL、空环境名称和含 `=` 的名称均为 InvalidInput；setter 不返回 Result，故 spawn/output 在任何 OS 副作用前统一验证。空参数和空环境值合法，空值不是删除。

Windows 使用明确非空的 application name 与独立可写 UTF-16 命令行；参数按 Microsoft C argv 引号与反斜杠规则编码，保留空参数。命令行中的 executable 使用反斜杠路径分隔符并始终加外层引号；普通参数不改写路径分隔符，仅在为空或含空格、制表符时加外层引号。参数内的字面引号仍转义，末尾反斜杠只在存在关闭引号时加倍。因此 `/c`、`echo` 这类独立参数保持原样，`echo child-out` 保持为一个带引号参数。不保证外部程序自定义解析规则，完整 shell 脚本使用 ShellCommand。含终止符的命令行超过 32767 个 UTF-16 单元返回 InvalidInput，不截断。

```text
struct Command
struct ShellCommand
struct Child
struct Stdio
struct ExitStatus
struct ChildStdin
struct ChildStdout
struct ChildStderr

fn Command.new(executable: Path) Command
fn Command.arg(self: &Self, arg: OsString)
fn Command.args(self: &Self, args: &[OsString])
fn Command.env(self: &Self, name: OsString, value: OsString)
fn Command.remove_env(self: &Self, name: OsString)
fn Command.cwd(self: &Self, path: Path)
fn Command.stdin(self: &Self, value: Stdio)
fn Command.stdout(self: &Self, value: Stdio)
fn Command.stderr(self: &Self, value: Stdio)

fn Stdio.inherit() Stdio
fn Stdio.null() Stdio
fn Stdio.pipe() Stdio
fn Stdio.file(file: File) Stdio
fn Command.spawn(self: &Self) Result[Child, process.Error]
fn Command.output(self: &Self) Result[process.Output, process.Error]

fn ShellCommand.new(script: string) ShellCommand
fn ShellCommand.with(executable: Path, leading_args: &[OsString], script: string)
    ShellCommand
fn ShellCommand.spawn(self: &Self) Result[Child, process.Error]
fn ShellCommand.output(self: &Self) Result[process.Output, process.Error]
#[track_caller] fn exit(code: int) !

fn Child.wait(self: &Self) Result[ExitStatus, process.Error]
fn Child.wait_cancel(self: &Self, cancel: &CancelToken)
    Result[ExitStatus, process.Error]
fn Child.try_wait(self: &Self) Result[Option[ExitStatus], process.Error]
fn Child.kill(self: &Self) Result[(), process.Error]
fn Child.detach(self: &Self) Result[(), process.Error]
fn Child.close(self: &Self) Result[(), process.Error]
fn Child.id(self: &Self) u32
fn Child.stdin(self: &Self) Option[ChildStdin]
fn Child.stdout(self: &Self) Option[ChildStdout]
fn Child.stderr(self: &Self) Option[ChildStderr]
fn ChildStdin.close(self: &Self) Result[(), io.Error]
fn ChildStdout.close(self: &Self) Result[(), io.Error]
fn ChildStderr.close(self: &Self) Result[(), io.Error]

struct Output {
    pub status: ExitStatus
    pub stdout: Bytes
    pub stderr: Bytes
}

fn ExitStatus.success(self: &Self) bool
fn ExitStatus.code(self: &Self) Option[int]
fn ExitStatus.signal(self: &Self) Option[int]
```

`Command` 的 Stdio 默认是 inherit，显式设置后才改为 null、pipe 或已有 File；`output()` 强制把 stdout/stderr 接成独立 pipe，并把 stdin 设为 null。它并行排空 stdout 与 stderr，再等待子进程退出，返回完整 Bytes；不提供无界 pipe 的隐式聚合上限，调用方需要对不受信任的输出自行使用 Stdio.pipe 并流式读取。手动 spawn + pipe 后直接 wait 不会替调用方排空 stdout/stderr；调用方必须并发读取，否则子进程可能因 OS pipe 满而等待。wait 会先关闭仍持有的 stdin，再等待退出；try_wait 不阻塞，只在状态已经可收集时返回 Some。

三个 pipe getter 仅在对应 Stdio 为 pipe 且 Child 尚可使用时返回 Some；重复取得的是共享关闭状态的资源别名，不转移 Child 的所有权。ChildStdin 实现 Write，ChildStdout/ChildStderr 实现 Read；detach/close 关闭所有别名的底层父端。Stdio.file 保留原 File 的资源租约，创建时使用独立临时副本，不消费或关闭调用者的 File。output 的 stdio 覆盖不修改 builder；任一排空失败时终止并清理子进程、取消另一排空操作并等其清理完成，返回最先观察的错误，不返回部分 Output。

wait 成功后退出状态被缓存，重复 wait 与 try_wait 观察同一个状态，不重复等待。kill 向目标发送强制终止；目标已经退出时返回成功，但 kill 不代替 wait。wait_cancel 只取消当前等待者并返回 Cancelled，既不 kill 也不改变 Child；其它等待者继续有效。Child 的资源 lease 最后释放时等价于显式 detach：关闭父侧管道和观察句柄，子进程继续运行；runtime supervisor 负责回收已脱离进程的终止记录。detach 是同一行为的显式幂等请求；detach 后不能再次 wait、kill 或 close。close 才是终止语义：若尚未退出则强制 kill，再 wait/reap；若已经退出则直接收集状态。close 成功后所有别名观察 Closed，close 本身幂等。对进程退出码为零以外的状态，wait 仍成功返回 ExitStatus，成功与否由 `success()` 判断；signal 只在目标能提供信号原因时返回 Some。

预取消的 wait_cancel 在改变 Child 或 stdin 前返回 Cancelled；在途取消只摘除本等待者。退出完成与取消同轮到达时先消费已提交退出结果。close 发布关闭意图后拒绝新操作，已有 wait 返回同一退出状态；重复 close 返回首次关闭结果。detach 后 wait/kill/close 返回 Closed；close 完成后仅 close 幂等，其它操作返回 Closed。id 始终返回原始 pid。脱离进程仍在运行时，单独的 supervisor 观察记录不阻止 runtime 自然退出，shutdown 不终止脱离进程。

全部用户协程结束后，runtime 自然退出对仍持有租约的 Child 执行相同的 detach 清理，关闭父侧管道并释放观察记录，不终止子进程；wait 已返回成功时无需再调用 close 才能正常退出。父进程的退出状态不因未被 GC 收集的 Child 或 pipe 值而改变。

Linux 与 macOS 正常退出 code 为 Some(0..255)、signal 为 None；信号退出 code 为 None、signal 为 Some(sig)。Windows code 是完整 u32 无符号扩展到 int，signal 为 None；退出码 259 也是可收集的正常状态，不能仅凭 STILL_ACTIVE 判断仍运行。success 仅对正常退出码 0 为 true。exit 复用 runtime 的进程终止入口，不运行剩余 defer；Linux 与 macOS 观察低 8 位，Windows 观察低 32 位。
管道缓冲读取在 raw 请求暂存区等待完成，只按实际读到的字节数建立托管 Bytes；短读不得把未使用的请求容量长期保留在 ByteBuffer 输出链中。请求释放仍必须晚于 native 完成及唯一一次字节复制，EOF 不追加数据。

ShellCommand.new 在 Linux 与 macOS 固定执行 `/bin/sh -c <script>`，在 Windows 用 GetSystemDirectoryW 取得系统目录下的 `cmd.exe`，固定 `/S /C`；其尾部按 cmd 的原始脚本规则包裹，不套用普通 CRT argv encoder。不读取 `$SHELL`、COMSPEC、PATH 或 PowerShell 偏好。`with` 使用显式 shell executable，并把 leading_args 后的最后一个 argv 元素设为完整 script，复用结构化 argv 编码。

ShellCommand 只接受裸 string，不提供自动模板、参数转义类型或动态拼接 lint。script 的 quoting、命令替换、重定向、glob、编码与注入风险全部按所选 shell 解释；包含不可信数据时必须改用结构化 Command。ShellCommand 是普通程序接口；build.gg 只能使用 std.build.run，不能借它绕过 build action 记录和权限门。

## 环境与虚拟 cwd {#process-environment}

`std.env.args()` 返回启动 argv 的不可变 OsString 快照。`args`、`get`、`vars`、`set` 和 `remove` 都是公开函数，可直接用 `std.env` 完整路径调用，也可通过模块导入调用。环境 API 读写真实 OS 进程环境：

```text
fn args() Vec[OsString]
fn get(name: OsString) Result[Option[OsString], env.Error]
fn vars() Result[Vec[(OsString, OsString)], env.Error]
fn set(name: OsString, value: OsString) Result[(), env.Error]
fn remove(name: OsString) Result[(), env.Error]
fn current_dir() Path
fn set_current_dir(path: Path) Result[(), io.Error]
```

`get` 成功时用 `Ok(None)` 表示未设置，用 `Ok(Some(value))` 表示变量存在，即使值为空；读取失败则返回 `Err`，与未设置不同。

`args` 每次返回启动 argv 的独立 Vec，修改结果不会改变进程参数；启动后修改宿主 argv 也不改变该快照。Windows 宿主 argv/cwd 若不能表示为严格 OsString，启动以 InvalidConfiguration 失败，不做有损替换。Gugu runtime 用一把启动时建立的专用进程锁线性化 get、vars、set、remove、cwd 替换和 Command.spawn 的环境/cwd 联合快照；任一 Gugu 协程只观察修改前或修改后的完整环境。外部 C/系统库不使用这把锁：程序若让 FFI 与 env.set/remove 并发访问宿主环境，行为由外部 ABI 决定，Gugu 不保证数据竞争安全。名称和值不得含 NUL；名称还不得为空或含 `=`，否则返回 InvalidInput。Windows 名称按系统 ordinal ignore-case 比较，Linux 按 byte 区分。set 空值后 get 返回 Some(空)，remove 后为 None，删除不存在的键成功。

Linux 环境 API 访问 libc 当前 environ/getenv/setenv/unsetenv，不把启动 envp 当作实时环境；返回值在锁内复制，不保留 libc 指针。Windows get/vars 遇到非法 UTF-16 返回 InvalidData，并仍释放系统环境块；空环境块返回空 Vec。宿主 `=C:` 等系统条目保留给 spawn，但不由 vars 作为普通可修改名称暴露。spawn 释放锁后仅在捕获的环境副本上应用 builder 覆盖，不重新读取全局状态；Windows 最终环境块按 ordinal ignore-case 排序并以双 NUL 终止。

cwd 不调用 OS chdir/SetCurrentDirectory。runtime 启动时读取一次宿主 cwd，之后维护进程内的不可变 Path 快照；set_current_dir 验证目标是目录后原子替换该快照。每个 fs 相对路径操作开始时捕获一次 cwd，并在 syscall 前合成绝对 Path；Command 默认把同一快照显式传给子进程。并发 set_current_dir 不会改变已经开始的 fs/spawn 操作。

set_current_dir 的相对路径基于调用时的旧 cwd；验证失败不改变状态，非目录返回 NotADirectory。空 Path 返回 InvalidInput，不能经 join 变成 cwd。单路径操作捕获一次 cwd；copy、rename、hard_link 在操作任何一端前用同一个 base 固定两端，递归 create_dir_all/remove_dir_all 在进入递归前固定根。symlink 只解析 link 位置，target 保持原始链接文本；read_link 返回宿主实际文本，不附加 cwd。ReadDir 保存解析后的绝对 root，后续 DirEntry.path/metadata 不受 cwd 更新影响。filesystem UnixAddr 在 bind/connect/send_to/datagram_connect 请求开始时解析一次，并重新检查最终 sockaddr 长度，超长返回 InvalidInput；收到的地址仍是原生快照，不改写来源。

FFI 与直接 syscall 仍看到进程启动时的宿主 cwd；需要确定互操作路径的代码必须传绝对 Path。虚拟 cwd 是进程级状态，不是 coroutine-local。

## 时间边界

`std.time` 提供不可序列化的单调 Instant、UTC SystemTime、Duration、sleep 与 timeout。Instant 使用目标提供的、计入系统挂起时间的单调时钟；它只能在同一进程中比较、哈希、用作稳定键、相减或构造 deadline，不能转换为 Unix timestamp。SystemTime 使用 UTC 墙钟，可以因校时跳变，不能测量持续时间；日历、locale 和时区数据库不在 std。

```text
fn Instant.now() Instant
fn Instant.elapsed(self: &Self) Duration
fn Instant.checked_add(self: &Self, duration: Duration) Option[Instant]
fn Instant.checked_sub(self: &Self, duration: Duration) Option[Instant]
fn Instant.checked_duration_since(self: &Self, earlier: Instant) Option[Duration]
fn SystemTime.now() SystemTime
fn SystemTime.checked_add(self: &Self, duration: Duration) Option[SystemTime]
fn SystemTime.checked_sub(self: &Self, duration: Duration) Option[SystemTime]
fn SystemTime.duration_since(self: &Self, earlier: SystemTime)
    Result[Duration, time.Error]
fn sleep(duration: Duration)
fn sleep_cancel(duration: Duration, cancel: &CancelToken)

struct TimedOut

fn timeout[T](duration: Duration, operation: fn(&CancelToken) T)
    Result[T, TimedOut]
```

Duration 分开保存秒和不足一秒的纳秒。`new(seconds: uint, nanoseconds: u32)` 将十亿以上的纳秒进位到秒，秒数溢出时 panic。`from_secs`、`from_millis`、`from_micros`、`from_nanos` 分别从 `uint` 个相应单位构造时长。`is_zero()` 判断是否为零。`RuntimeStats.gc_pause_total` 使用同一 Duration 类型。

`Duration::checked_new(seconds: uint, nanoseconds: u32)` 使用和 `new` 相同的进位规则：例如 `Duration::checked_new(5, 1500000000)` 返回 6 秒又 500 毫秒的 `Some`；进位后秒数超出 `uint` 时返回 `None`，不会 panic。

Duration 实现 `Default`：`Duration::default()` 返回零秒零纳秒，与 `Duration::from_secs(0)` 相等。在要求 `Default` 的泛型代码和数组、元组默认值中，同样使用这个零时长；该操作不读取时钟。

Duration、Instant、SystemTime 均实现 `Clone`。克隆只复制已保存的时长或时间点，不重新采样任何时钟，不改变归一化结果；之后重新绑定原值、替换原集合中的槽不会改变其克隆。Instant 与 SystemTime 没有默认时间点，不实现 `Default`，克隆也不赋予 Instant 跨进程比较或序列化能力。

Instant 与 SystemTime 均实现 `Eq`、`Ord`、`Hash`、`StableHash` 与 `StableOrd`，只比较同类型的已保存时间点；相等关系和全序按保存的无符号纳秒值确定。Hash 向 hasher 馈送一次这个 `uint` 值，与相等关系一致。这些操作不采样时钟，复制进集合的键不随外部重新绑定或时钟回拨改变。SystemTime 的排序按保存的 UTC 样本而非采样先后，回拨后的样本可能排在先前样本之前；`duration_since` 的回拨错误契约不变。Instant 的稳定键仅限进程内使用，哈希不提供可序列化的时间点，也不赋予跨进程比较能力。

`as_secs()` 返回 `uint` 个完整秒，`as_millis()`、`as_micros()`、`as_nanos()` 返回 `u128` 个相应单位的总量。`subsec_millis()`、`subsec_micros()`、`subsec_nanos()` 只换算不足一秒的余量，返回 `uint`。返回整数单位时舍去小于该单位的部分，不四舍五入。

`as_secs_f64()` 返回包含秒内余量的近似秒数：用 `f64` 将完整秒数与纳秒换算成的浮点秒数相加。`as_secs_f32()` 将这一结果转换为 `f32`。两者在整个时长值域内都返回非负有限值，不读取时钟；可能因舍入丢失亚秒余量，大数值也可能舍入完整秒数。需要精确总量时用 `as_nanos()`。

`Duration::checked_from_millis(millis: u128)`、`Duration::checked_from_micros(micros: u128)`、`Duration::checked_from_nanos(nanos: u128)` 从相应单位的总量构造 `Option[Duration]`，不截断输入。可表示时返回精确的 `Some`，超过最大时长时返回 `None`。总纳秒数本身超过 `uint` 不算溢出；例如 `Duration::checked_from_nanos(u128(~uint(0)) + 1)` 返回 18446744073 秒又 709551616 纳秒。只有归一化后的整秒数超过 `uint` 才返回 `None`。因此 `Duration::checked_from_nanos(d.as_nanos()) == Some(d)` 对所有时长成立；从总微秒数或总毫秒数还原时，先前舍去的余量不会恢复。

Duration 实现 `Eq`、`Ord`、`Hash`、`StableHash` 与 `StableOrd`，按归一化后的时长比较。Hash 向同一 hasher 依次馈送归一化的秒数和秒内纳秒数，均为 `uint`；相同的时长不因构造单位或纳秒进位而改变相等关系或哈希结果。时长按值保存这两个标量，不读取时钟，允许用作哈希集合和有序集合的稳定键；重新绑定调用方的时长不会改变已复制入集合的键。`checked_add(rhs: Duration)` 和 `checked_sub(rhs: Duration)` 返回 `Option[Duration]`，纳秒进位或借位后能表示即返回 `Some`，秒数溢出或结果为负时返回 `None`。

`checked_mul(factor: uint)` 与 `checked_div(divisor: uint)` 同样返回 `Option[Duration]`。乘法对整个时长缩放，结果超过最大时长时返回 `None`，任何时长乘零都得到零。除数为零时返回 `None`，否则按总纳秒数整除，舍去不足一纳秒的部分，不分别对两个字段取整。

例如 `Duration::new(3, 500000000).checked_div(2)` 返回 1 秒又 750 毫秒：整秒相除余下的 1 秒也要和原来的 500 毫秒一起计算。除数非零时，即使原时长的总纳秒数大于 `uint`，结果也一定可表示。

乘法的溢出判定包括纳秒部分产生的进位：完整秒的乘积可由 `uint` 表示，但加上进位后越界，仍返回 `None`。反之，只要归一化的结果能表示，总纳秒数超过 `uint` 也不影响结果。例如 999999999 纳秒乘 `~uint(0)` 仍返回 `Some`，且保留纳秒精度。

`saturating_add(rhs: Duration)`、`saturating_sub(rhs: Duration)` 和 `saturating_mul(factor: uint)` 直接返回 `Duration`。结果能表示时，与相应的 `checked_*` 返回的 `Some` 值相同。减法结果为负时返回零；加法和乘法超过上限时返回 `Duration::new(~uint(0), 999999999)`，包括纳秒进位导致的溢出。

`abs_diff(rhs: Duration)` 返回两个时长的绝对差，保留纳秒精度。交换两个参数结果不变，相等时返回零；即使输入为零和最大时长，差值也总能由 `Duration` 表示。该操作不读取时钟，不返回负值或 `Option`。

Instant 和 SystemTime 的 `checked_add(duration)`、`checked_sub(duration)` 分别从已保存的时间点加上、减去非负时长，返回同类型的新时间点。零位移返回相同值；精确纳秒结果超出时间点可表示的无符号 `uint` 纳秒范围时返回 `None`，不截断时长或 panic。两个操作都不读取时钟、不修改原值；SystemTime 的位移不提供单调计时保证。

Instant 的比较和相减只对同一进程产生的值定义；不同进程或反序列化值不能互相比较。`instant.elapsed()` 测量从 `instant` 表示的时刻到本次调用采样时刻的时长；接收者晚于本次采样时刻时，结果饱和为零。测量两个已保存时刻 `t1` 到 `t2` 的间隔使用 `t2 - t1`；`t1.elapsed()` 的终点是调用时刻，不是先前保存的 `t2`。Instant 实现 `Eq` 与 `Ord`；`Instant - Instant` 输出 `Duration`，右操作数晚于左操作数时饱和为零时长。需要区分逆序和相等时使用 `t2.checked_duration_since(t1)`：`t2 < t1` 时返回 `None`，相等时返回 `Some` 包裹的零时长，其余情况返回 `Some(t2 - t1)`。该操作只比较已保存的两个值，不再采样。SystemTime 的 duration_since 在 earlier 晚于当前值时返回 ClockWentBackward，不把墙钟回拨伪装成负 Duration。Duration 不含时区、日历或闰秒；Gregorian 日历和 leap second 不进入稳定语义。sleep(0) 立即返回，正 duration 至少等待该时长；sleep_cancel 被取消时返回 Cancelled，取消不会撤销已经完成的等待。timeout 是带 CancelToken 的操作组合器：`operation` 在新建协程上运行并取得一个新建的 `CancelToken`；deadline 到期时线性化为取消该 token 并返回 `Err(TimedOut)`，在同一时间窗内已经线性化完成的 operation 仍返回其 `Ok` 结果。operation panic 时该 panic 传播给 `timeout` 的调用方，保留原始消息和调用点。超时不强制终止外部资源：被取消的协程在自己的取消观察点结束，`timeout` 不等待它收尾，调用方必须使用操作自身的取消契约。

立即完成的 operation 同样经 Join 交付完整的 `T` 值，包括整数和 string；不得将成功载荷清零或截断。该要求也适用于操作读取捕获文本的情况。

## 运行时控制与信号订阅

`std.runtime` 只公开进程级 runtime 控制和观测，不公开调度队列、GC 元数据、协程栈图或 runtime 私有 TLS。启动环境变量、状态转换、资源耗尽和报告格式见[运行时与运维语义](runtime.md)。

```text
enum RuntimeError {
    InvalidValue,
    Terminating,
}

enum GcTarget {
    Automatic(uint),
    Off,
}

struct TraceConfig {
    pub scheduler: bool,
    pub gc: bool,
    pub signal: bool,
    pub panic: bool,
}

struct RuntimeStats {
    pub live_coroutines: uint,
    pub live_os_threads: uint,
    pub parallelism: uint,
    pub heap_committed_bytes: uint,
    pub heap_live_bytes: uint,
    pub stack_reserved_bytes: uint,
    pub stack_committed_bytes: uint,
    pub stack_live_bytes: uint,
    pub dirty_cpu_active: uint,
    pub dirty_cpu_waiting: uint,
    pub blocking_bridge_active: uint,
    pub blocking_bridge_waiting: uint,
    pub blocking_bridge_workers: uint,
    pub blocking_bridge_queue_bytes: uint,
    pub timer_live: uint,
    pub timer_cancelled: uint,
    pub timer_overflow_bytes: uint,
    pub gc_cycles: uint,
    pub gc_pause_total: Duration,
    pub signal_events_dropped: uint,
    pub trace_events_dropped: uint,
    pub runtime_committed_bytes: uint,
    pub pending_return_bytes: uint,
    pub owner_cache_bytes: uint,
    pub reclaimable_bytes: uint,
    pub remote_return_batches: uint,
    pub remote_return_hops: uint,
    pub forwarded_messages: uint,
    pub mark_ticket_batches: uint,
    pub edge_delta_batches: uint,
    pub mark_credit_pending: uint,
    pub shared_handle_resolves: uint,
    pub shared_handle_forwards: uint,
    pub turn_region_resets: uint,
    pub region_promotions: uint,
    pub compressed_ref_decodes: uint,
    pub range_reserved_bytes: uint,
}

fn available_parallelism() uint
fn parallelism() uint
fn set_parallelism(value: uint) Result[uint, RuntimeError]
fn gc_target() GcTarget
fn set_gc_target(value: GcTarget) Result[GcTarget, RuntimeError]
fn memory_limit() Option[uint]
fn set_memory_limit(value: Option[uint]) Result[Option[uint], RuntimeError]
fn stack_limit() uint
fn safepoint_poll()
fn collect()
fn stats() RuntimeStats
fn trace_config() TraceConfig
fn set_trace(value: TraceConfig) Result[TraceConfig, RuntimeError]
```

观测数据通过 `std.runtime.stats()` 返回的 `RuntimeStats` 字段读取，例如 `std.runtime.stats().heap_live_bytes` 与 `std.runtime.stats().runtime_committed_bytes`；这些字段不是模块自由函数。内存账本分区中的 `live_bytes` 与托管对象载荷统计 `heap_live_bytes` 口径不同，不能互换。

setter 是进程级操作，按调用的线性化顺序采用最后发布的值；不会建立业务数据的 happens-before。`set_parallelism` 的参数必须大于 0，动态降低只回收空闲逻辑处理器；`set_gc_target` 的 `Automatic(p)` 使用非负百分数，`Off` 只关闭堆增长触发；`set_memory_limit(None)` 表示无软上限。所有 setter 在 `Terminating` 中返回 `RuntimeError::Terminating`。`collect()` 等待一个完整 GC 周期完成，但不保证空闲页返还 OS，也不运行 finalizer。

`safepoint_poll()` 是无参数 compiler intrinsic：fast path检查当前 `LogicalProcessor` 的抢占/GC poll word，slow path可以确认 stop、保存 roots、让出 coroutine并在恢复后继续。它不执行 I/O，不在 asm、`#[naked]` 或带函数体的 `#[ffi(dirty_cpu)]` 中可用。

`std.runtime` 还登记以下内部 compiler intrinsic；它们按规范路径识别，导入别名不改变原语身份，不是可取地址的普通函数：

```text
fn ownership_publish[T](place: T, value: T)
fn root_publish[T](place: T, value: T)
```

两者均返回 `()`，类型实参可以省略并由目标位置与值共同推断，也可用 `::[T]` 显式指定；只允许一个类型实参和两个值实参。`place` 必须是位置表达式，与 `std.ptr.addr_of` 一样只计算目标地址、不读取旧值；临时值等非位置实参是编译错误。目标地址先于 `value` 求值，二者均在发布区域外完成，随后就地存储句柄。

`T` 必须是受管句柄类型：`&T`、切片、`chan`、`Join`、函数值或 `dyn`。聚合值、`string`、原始指针和位类型不能用于这两个原语；它们不执行 COW、resource 或其它聚合语义复制。

整条存储及其 GC 混合写屏障位于 `NoSafepointRegion` 内，原因分别为 `OwnershipPublish` 与 `RootPublish`。需要写屏障时，区域外的 `BarrierReserve` 保证处理器屏障 buffer 有足够 shade 与 card-mark 额度，区域内只允许不带 refill slow edge 的 `GcWriteBarrierReserved`。这两个原语不建立 happens-before，不替代普通赋值或同步操作，也不得写进 asm 模板；调用方不能借此构造任意无 safepoint 区域。

`heap_committed_bytes` 是 managed heap 数据页的提交量，包含块内未使用页和大对象对齐开销；它与 `runtime_committed_bytes` 分开报告，但两者之和用于 runtime memory limit。`stack_reserved_bytes`、`stack_committed_bytes`与`stack_live_bytes` 分别观察地址 reservation、已提交宿主页和 live coroutine逻辑 stack容量，三者会因亚页共享、cache和decommit而不同；`dirty_cpu_active` 是当前执行 native work的数量，`dirty_cpu_waiting` 是已发布 bridge roots但等待 dirty 额度的调用数。`blocking_bridge_active` 是已取得 BridgeCredit 并执行普通 blocking native 的调用数，`blocking_bridge_waiting` 是 admission waiter 或已发布普通 bridge roots但尚未取得 credit 的调用数，`blocking_bridge_workers` 不超过 `max_blocking_workers`，`blocking_bridge_queue_bytes` 包含 waiter metadata 与排队 payload。timer字段分别统计 active wheel/heap entries、已取消但尚未 compact 的 entries与 overflow heap/runtime slab bytes。上述统计会随并发调度立即变化，不提供取消 native work、强杀线程、固定调度顺序或固定回收时刻的能力。

`std.signal` 把普通 OS 终止通知显式交给用户。没有订阅者时遵循目标 OS 默认动作；订阅不会自动取消根协程、触发 panic 或等待其它用户协程。fatal signal、`SIGKILL`、`SIGSTOP` 和 Windows 不可拦截的同步 fault 不在订阅集合中。

`subscribe` 与 `subscribe_with_capacity` 都支持完整模块路径调用及项导入。空信号列表返回 `InvalidSignal`，零容量返回 `InvalidCapacity`，这些参数错误在访问宿主信号接口前报告；有效订阅尚无事件时 `try_recv()` 返回 `Empty`。

Linux 与 Windows 上成功订阅返回的句柄均持有活动资源租约；复制句柄后共享订阅状态，显式重复 `close()` 幂等，不能在构造返回时提前结束租约。

```text
enum Signal {
    Interrupt,
    Terminate,
    #[cfg(any(os = "linux", os = "macos"))] Hangup,
    #[cfg(any(os = "linux", os = "macos"))] User1,
    #[cfg(any(os = "linux", os = "macos"))] User2,
    #[cfg(os = "windows")] Break,
}

enum Error {
    Closed,
    Unsupported,
    InvalidSignal,
    InvalidCapacity,
    Empty,
}

struct SignalEvent {
    pub signal: Signal,
    pub occurrences: uint,
}

struct SignalSubscription

fn subscribe(signals: &[Signal]) Result[SignalSubscription, signal.Error]
fn subscribe_with_capacity(signals: &[Signal], capacity: uint)
    Result[SignalSubscription, signal.Error]
fn SignalSubscription.recv(self: &Self) Result[SignalEvent, signal.Error]
fn SignalSubscription.try_recv(self: &Self)
    Result[SignalEvent, signal.Error]
fn SignalSubscription.close(self: &Self)
fn SignalSubscription.dropped(self: &Self) uint
```

`signals` 不能为空，重复项合并；默认队列容量为 16，显式容量必须大于 0。一个进程可以有多个订阅，每个订阅收到匹配信号的独立副本。相同信号在同一订阅尚未取走时合并，`occurrences` 饱和递增；计数饱和后的额外到达也计入 `dropped()`。不同信号各占一个队列项。队列满时不阻塞 OS 信号处理路径，新增事件计入 `dropped()`。`recv` 只挂起当前协程，`try_recv` 不阻塞；关闭且取尽队列后返回 `signal.Error::Closed`，未关闭但无事件时 `try_recv` 返回 `signal.Error::Empty`。最后一个 `SignalSubscription` 句柄 lease 释放等价于 `close()`。

`subscribe` 成功返回时，返回值已经持有有效资源租约；创建函数的局部值结束不能提前关闭订阅。对返回值按值复制、传参后，所有副本共享该订阅的队列和关闭状态。

`std.panic.panic(message)` 是 `!` 返回的 lang item，必须带 `#[track_caller]`。它恰好接收一个 `string` 实参；其它类型或实参数量都是编译错误。它与 `catch` 共享当前协程的展开边界；未处理时由[运行时与运维语义](runtime.md)产生 `unhandled-panic` 报告。标准库不提供 Go 式 `recover`，也不提供可以抑制 fatal、替换默认报告或改变退出类别的全局 panic hook。被 `catch` 或 `Join.wait()` 处理的 panic 不自动写 runtime 报告。

`std.panic.catch[T, F: Fn() T](f: F) Result[T, Panic]` 同步调用 `f`，正常完成返回 `Ok(T)`；发生 panic 时逐层运行回调调用链中的 defer，并以 `Err(Panic)` 返回。边界外的 defer 保持登记，直到外层作用域退出；捕获后可以继续执行并再次捕获新的 panic。嵌套 `catch` 由最近的边界处理，panic 消息与原始位置在展开结束后仍有效。通过函数值或动态接口方法进入的调用同样沿当前调用链传播到最近的捕获边界。

```text
#[track_caller]
fn panic(message: string) !
```

运行时 trace 通过 stderr 输出 `gugu-runtime-trace-v1` 逐行 JSON；报告和回溯的环境变量、字段及 fatal 分类见[运行时与运维语义](runtime.md)。

## 机器数值与数学 {#machine-math}

数学自由函数位于 `std.math`，浮点函数接受并返回 `f64`；`f32` 与 `f64` 同时提供对应固有方法，方法保持接收者的浮点宽度。`fma(x, y, z)` 与 `x.fma(y, z)` 只对精确的 `x * y + z` 作一次 nearest ties-even 舍入，包括溢出相消与次正规结果；它们不等同于分别舍入乘法和加法。 [校准差值示例](../guide/getting-started.md#fma-calibration)对照了两个等价实数表达式在 `f32` 中的不同结果。

`is_finite`、`is_infinite`、`is_nan` 返回 `bool`。前者匹配所有有限值（含正负零和次正规数），中者只匹配正负无穷，后者匹配所有 NaN 位型，不区分符号、载荷或是否为 quiet NaN。自由函数接收 `f64`；`f32` 与 `f64` 也提供同名固有方法，在各自的位宽上判断，不进行浮点运算。

`is_normal` 和 `is_subnormal` 也是按原位宽判断的 `bool` 谓词，不进行浮点运算。正规数是非零的有限值，且其绝对值不小于该位宽的最小正正规数；次正规数是绝对值更小的非零有限值。正负零、正负无穷和所有 NaN 在两项中都返回 `false`。两者提供 `f64` 自由函数和 `f32`、`f64` 固有方法；`f32` 的次正规数不会因为转成 `f64` 后是正规数而被错误归类。

`is_sign_positive` 和 `is_sign_negative` 只读取浮点数原位宽的符号位。符号位为 0 时前者返回 `true`，为 1 时后者返回 `true`，两者互补。正零为正号、负零为负号；无穷、次正规数以及带任意载荷的 NaN 同样按符号位判断。它们提供 `f64` 自由函数及 `f32`、`f64` 固有方法，不进行浮点比较、不扩宽也不改写值。

`std.math` 只稳定机器整数和 IEEE `f32` / `f64` 的完整数值层。BigInt、Decimal、Rational、Complex 与 SIMD 是官方 Registry package，不进入 std。

每个整数类型提供 checked、saturating 与 overflowing 的 add/sub/mul/div/rem/neg（无符号类型没有 neg），以及 rotate_left/right、leading/trailing_zeros、leading/trailing_ones、count_ones、count_zeros、swap_bytes、reverse_bits、min、max、clamp 和 radix parse/format。checked 运算失败返回 None；saturating 钳位到类型边界；overflowing 返回 `(wrapped_value, overflowed)`。运行时普通算术仍按[类型系统](types.md)的环绕规则。
位计数以实际整数类型的全部位为范围，结果为 `uint`；例如 `int` 值 100 的 `leading_zeros()`、`trailing_zeros()`、`count_ones()` 分别为 57、2、3。零值的 `leading_zeros()` 和 `trailing_zeros()` 都等于该类型的位宽。有符号整数按同宽二进制位型计数，不把符号扩展出的高位算入结果。对 `u128(1) << 64`，两者分别为 63 和 64。

`abs_diff(other: Self)` 计算两个同类型整数的绝对差，返回同位宽的无符号整数。相等时结果为零，交换实参不改变结果。即使两个数分别是有符号类型的最小值和最大值，差值也精确可表示。例如 `i8(-128).abs_diff(127)` 返回 `u8(255)`，`int::abs_diff(-7, 4)` 返回 `uint(11)`。该操作不先在有符号类型中做可能环绕的减法。

无符号整数的 `is_power_of_two()` 在且仅在值的二进制表示只有一个 1 时返回 `true`。零不是二次幂。`checked_next_power_of_two()` 返回 `Option[Self]`，包含不小于当前值的最小二次幂；零和一都得到 `Some(1)`。若需要的值超出接收者位宽则返回 `None`，不环绕。例如 `u8(128)` 得到 `Some(128)`，`u8(129)` 得到 `None`。

`leading_ones()`、`trailing_ones()` 分别统计从最高位、最低位开始连续的 1，`count_zeros()` 统计全部零位。比如 `u8(0xe7)` 的位型是 `11100111`，三个结果依次为 3、3、2；`i8(-2)` 的位型是 `11111110`，结果为 7、0、1。全为 1 时两端计数均等于位宽，零位数为 0。

`rotate_left(count: uint)` 和 `rotate_right(count: uint)` 在当前整数类型的位宽内循环移位，返回相同类型。旋转量按位宽取模，整圈保留原值。有符号整数也按位型轮转，不用符号位填充。例如 `i8(-128).rotate_left(1)` 得到 1，`i8(-127).rotate_right(9)` 得到 -64。

`count_ones()` 统计同宽位型中的 1，`i16(-2).count_ones()` 为 15。`reverse_bits()` 反转全部位的顺序，`swap_bytes()` 只反转字节顺序并保留每个字节内部的位序；二者返回原整数类型。8 位值交换字节不变；128 位值反转时也交换高低两个 64 位半区。两次相同的反转得到原值。

上述整数方法同时支持值接收者和类型限定调用，例如 `7.checked_add(3)` 与 `int::checked_add(7, 3)`。除数为零时 checked_div/checked_rem 返回 None，saturating/overflowing 的 div/rem panic；有符号最小值除以 -1 属于溢出，余数的环绕值为零。radix 解析入口为 `T::parse(text, radix)`，格式化入口为 `value.format_radix(radix)`；两者返回 Result，`ParseIntError` 区分 `InvalidRadix`、`InvalidDigit` 与 `Overflow`。`ParseIntError` 与 `ParseFloatError` 均实现 `Eq`、`Error`、`Print` 和 `Debug`；`Print` 与供人阅读的中文 `message()` 一致，`source()` 为 `None`，机器处理使用具体错误类型与变体。

`ParseIntError` 按变体判等，`ParseFloatError` 没有附加信息，任意两个该类型的值相等。整数解析和进制格式化的结果可以直接比较，例如 `u8::parse("256", 10) == Err(ParseIntError::Overflow)`。浮点错误本身可比较，但 `f32` 与 `f64` 不实现 `Eq`，因此浮点解析的整个 `Result` 仍不能用 `==` 比较。

在更新有限宽度的计数前，用 `checked_add` 区分恰好达到上界与无法表示的结果，见[批次登记示例](../guide/getting-started.md#bounded-batch-count)。

`checked_mul` 依据数学乘积能否由返回类型精确表示判断溢出，不以环绕后的低位为准。例如令 `w = u128(1) << 64`，`(w + 1).checked_mul(w - 1)` 恰好得到 `Some(~u128(0))`，而 `w.overflowing_mul(w)` 返回 `(0, true)`。

非零除数下，有符号商向零截断，余数为零或与被除数同号。例如 `int(-19).checked_div(4)` 得到 `Some(-4)`，对应的 `checked_rem(4)` 得到 `Some(-3)`。

进制格式化使用小写 `a` 到 `z` 表示 10 到 35，不添加进制前缀、正号或多余的前导零；零输出 `0`，负值用 `-` 加绝对值，即使是对应类型的最小值。相同进制下，格式化结果可以由该整数类型原样解析。解析接受大小写字母，恰好等于类型上界或下界的值不会溢出。
格式化只去掉整个数字左侧的多余零，不省去中间或末尾的零。例如 `((u128(1) << 64) + 1).format_radix(16)` 得到 `Ok("10000000000000001")`。

浮点接口至少包括 abs、copysign、floor、ceil、trunc、round、round_ties_even、fract、sqrt、cbrt、hypot、pow、exp/exp2/expm1、ln/log2/log10/log1p、sin/cos/tan、asin/acos/atan/atan2、sinh/cosh/tanh、asinh/acosh/atanh、erf/erfc、gamma/lgamma，以及 e、pi、tau、sqrt2 和相应常量。基本算术遵循 IEEE 754；超越函数对有限结果的误差不超过 1 ulp，NaN、infinity、signed zero 与 domain error 由函数的 IEEE 规则决定，不返回 Result。

数值解析不接受前后空白，除非调用者先 trim。整数 radix 为 2..36，超出范围是 InvalidRadix；语法错误与目标类型溢出是不同 ParseIntError 变体。浮点解析入口为 `f32::parse(text)` 与 `f64::parse(text)`，接受带可选正负号、小数点和十进制指数的十进制数，以及 `inf`、`+inf`、`-inf` 与 `NaN`；其他拼写与无效语法返回 ParseFloatError。结果直接按目标宽度作 nearest ties-even 舍入，`f32` 不经过 `f64` 中间值；溢出得到相应符号的 infinity，下溢保留 signed zero。格式化走静态格式 trait。
解析的精度与十进制系数的大小、指数是否写成科学计数法无关。例如 `f32::parse("1.0000000596046448")` 直接舍入到比 `1.0` 大一个最小间隔的值，而非先按 `f64` 舍入后再转换得到的 `1.0`。
整数解析只读取传入的字符串视图；例如 `"茶:+00fF/🍵"[4..9]` 在十六进制下解析为 `255`。单独的符号和空视图是 `InvalidDigit`，NUL 不能用于截断文本。

## 随机

`std.random` 不提供隐式进程全局或 coroutine-local RNG。安全随机、可替换快速随机与序列稳定算法是三个不同类型：

```text
struct SystemRandom
struct FastRandom
struct Xoshiro256PlusPlus

fn SystemRandom.fill(destination: &[byte]) Result[(), random.Error]
fn SystemRandom.bytes(count: int) Result[Bytes, random.Error]
fn SystemRandom.int(range: Range) Result[int, random.Error]

fn FastRandom.from_system() Result[FastRandom, random.Error]
fn FastRandom.from_seed(seed: u64) FastRandom
fn FastRandom.next_u64(self: &Self) u64

fn Xoshiro256PlusPlus.from_seed(seed: u64) Xoshiro256PlusPlus
fn Xoshiro256PlusPlus.next_u64(self: &Self) u64
```

SystemRandom 直接使用目标 OS 的 CSPRNG，失败返回具体 error。FastRandom 的算法是工具链实现细节；相同 seed 只在同一工具链构建身份内可复现，升级后可以变化。Xoshiro256PlusPlus 的 seed expansion 与输出序列属于稳定 API：相同 u64 seed 在所有目标和工具链产生相同 u64 序列，不能用于密码学。

`Xoshiro256PlusPlus::from_seed` 用 SplitMix64 从 seed 连续产生四个状态字，按 xoshiro256++ 1.0 更新和输出；`fill` 按每个输出字的小端字节顺序写入。`random.Error.code` 保留平台错误码；该错误实现 `Error`、`Print` 和 `Debug`，`Print` 与包含错误码的中文 `message()` 一致，`source()` 为 `None`，程序不能通过解析消息替代读取 `code`。`SystemRandom.fill` 在成功取得全部字节后才写入目标切片，失败不改变目标；空切片不访问系统随机源，`bytes` 的负数长度 panic。

FastRandom 与 Xoshiro256PlusPlus 共享标准采样方法：无偏 `int(a..b)`、`uint_below(bound)`、`float()`、`fill(&[byte])` 和 `shuffle(&[T])`。整数范围半开且必须 a < b，bound 必须大于 0，否则 panic；实现必须用 rejection sampling 或等价无偏算法，禁止直接 modulo。`float()` 在所有实现中均匀生成 `[0, 1)`，永不返回 1。shuffle 使用无偏 Fisher–Yates。SystemRandom 的相应采样返回 Result；已经成功构造的 PRNG 采样不失败。

## FFI 辅助类型

`std.ffi` 提供 C ABI 的字符串边界和目标相关的透明 C 类型别名；它不改变 `extern "C"` 可接受类型集合。别名的完整宽度与符号性表见[平台与 ABI 参考](platform-abi.md)。`CString` 拥有以单个 NUL 结尾的 byte 序列，`CStr` 是外部拥有、NUL 终止序列的非拥有视图：

```text
struct CString
struct CStr
struct NulError { offset: int }
struct InvalidCString

fn CString.from_string(value: string) Result[CString, ffi.NulError]
fn CString.from_bytes(value: Bytes) Result[CString, ffi.NulError]
fn CString.as_bytes(self: &Self) Bytes
fn CString.as_ptr(self: &Self) *byte
unsafe fn CStr.from_ptr(pointer: *byte) Result[CStr, ffi.InvalidCString]
fn CStr.to_bytes(self: &Self) Bytes
fn CStr.to_string(self: &Self) Result[string, text.EncodingError]
fn CStr.to_string_lossy(self: &Self) string
```

本模块还导出下列透明别名，用于直接对应 C 头文件中的标量类型：

```text
c_char c_schar c_uchar c_short c_ushort
c_int c_uint c_long c_ulong c_longlong c_ulonglong
c_size c_ssize c_intptr c_uintptr c_ptrdiff c_wchar
c_bool c_float c_double
```

这些别名不创建新的类型或 `TypeId`；`c_long`、`c_wchar` 等的目标差异必须按[平台与 ABI 参考](platform-abi.md)的表使用。

`CString.from_*` 拒绝输入中已有 NUL，并在末尾补一个 NUL；as_bytes 不包含终止 NUL，as_ptr 指向以 NUL 结尾的表示。向外部函数传递该指针时，调用方必须让 CString backing 在整个外部调用期间保持 pinned，或把内容复制到 `std.mem` 的非移动缓冲；指针不能跨越可能触发 GC 的 safepoint 保存。`CStr.from_ptr` 要求 pointer 非空、指向可读且最终存在 NUL 的内存；扫描越界、保存超过外部内存寿命或让 CStr 逃逸为长期 Gugu 值都是调用方违反 unsafe 契约。CStr 转换为 Bytes/string 会复制到 Gugu 自有存储，UTF-8 无效时只允许使用 to_string_lossy 或接收 EncodingError。std.ffi 不提供动态库加载器、C varargs、任意 ABI 转换、外部线程手工注册或跨边界异常封装。
