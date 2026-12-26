# 接口、实现与特化

本章规定 trait、impl、运算符重载、约束、特化与否定 impl。方法与关联函数的路径解析见[函数与闭包](functions.md)，`dyn Trait` 的形成条件见[类型系统](types.md)。

没有类、没有继承、没有可覆盖的槽。多态是：单态化泛型、枚举、闭包、以及显式的 `dyn Trait`。

## `trait`

<!-- docs-example: parse -->
```gugu
trait Add[Rhs] {
    type Output
    fn add(self, rhs: Rhs) Self::Output
}

trait Dim {
    const N: int
}
```

- 方法签名是契约。可以有默认方法体。
- 可以有关联类型。
- 可以有关联常量：`const N: int`。必须 comptime 可求值。在 impl 里写 `const N = 4`（类型可省略）。使用处写 `Self::N` / `Trait::N` / `Type::N`。出现在数组长度、`comptime` 参数、`match` 范围端点里。
- 泛型体内的 `T::N` 与默认方法内的 `Self::N` 按约束确定关联项，并在实例化后取具体 impl 的常量值；推断实参与显式 `::[...]` 实参遵守同一规则。trait 可为关联常量提供默认值，只有具体 impl 未声明同名常量时才使用；泛型体不能在选择具体 impl 前固定为默认值。不同接收类型或不同 trait 实参的同名关联常量保持独立，结果保留其声明类型。同一目标上，具体类型的直接读取与该类型的泛型实例读取同一关联项时，必须得到相同值。
- 可以有无 `self` 的关联函数；调用写 `Trait::name(...)` 或能唯一确定时的 `Type::name(...)`。泛型体可凭约束调用 `T::name(...)`，例如 `T: Default` 下的 `T::default()`。透明别名展开后查找底层类型的方法，`Option[int]::default()` 与以该类型的别名调用等价。
- 泛型参数写在 `[]` 里。
- 禁止 `trait A: B` 继承。要组合约束写 `T: A + B`。
- 禁止默认类型实参。

运算符重载通过指定 trait 完成，不能随意给任意符号写全局函数：

| 运算符 | 标准库 trait |
|--------|-----------------|
| `+ - * / %` | `Add` `Sub` `Mul` `Div` `Rem` |
| `+=` 等 | 对应 `AddAssign` 等 |
| `== !=` | `Eq` |
| `< <= > >=` | `Ord` |
| `[]` | `Index` |
| 二元 `& \| ^ << >>` | `BitAnd` 等 |

禁止重载：`&&` `||`（短路）、`.`、`=`（赋值）、`async`、`select`、channel 的 `send`/`recv`、`?`（除非该类型实现 `Try`）。一元 `&` 是取引用，不能重载。

内置整数、浮点、`string` 的 `==` 与整数/浮点算术由编译器直接降成指令；溢出与 IEEE 规则见 [类型](types.md)。整数提供 `Add`、`Sub`、`Mul`、`Div`、`Rem` 及其复合赋值 trait；浮点只提供 `Add`、`Sub`、`Mul`、`Div` 及其复合赋值 trait。浮点在运行时和 comptime 中均不支持 `%` / `%=`，不满足 `Rem` / `RemAssign`，用户不能为浮点手写肯定实现，blanket impl 也不能赋予浮点这两项能力；用户结构体与枚举仍可实现它们。语言同时提供 `impl Add[string] for string`（`Output = string`）和 `AddAssign`。`Clone` 见 [传递](passing.md)，只表示深拷贝。

显式调用内建运算符方法时，值方法返回对应运算的结果，复合赋值方法（如 `n.add_assign(step)` 或 `AddAssign[int]::add_assign(n, step)`）通过 `&Self` 更新接收者并返回 `()`。接收者和右操作数按调用顺序各求值一次，字段、数组元素和自动解引用后的接收者都保留原槽。整数除法、取余和移位方法与运算符遵守相同的除零、负移位检查；检查失败不写回。

## 语言认识的 trait

这些在预导入里，编译器按名字挂钩。用户给自己的类型 `impl`，不能重新声明这些 trait。

### `Print` 与格式 trait

默认插值与 `std.io.print` / `println` 通过 `Print` 构建 UTF-8 文本：

```text
trait Print {
    fn print(self: &Self, out: &Formatter)
}
```

`Formatter` 在 `std.fmt`，只写当前构建中的 string，不直接执行 I/O。接收者是 `&Self`，避免格式化大值时产生语义复制。`Debug`、`Binary`、`Octal`、`LowerHex`、`UpperHex`、`LowerExp` 与 `UpperExp` 分别承接 `?`、`b`、`o`、`x`、`X`、`e`、`E` 格式码；不存在相应 impl 是编译错误，见[标准库 · 静态格式化](standard-library.md#static-formatting)。

语言或标准库必须为内置标量、string、bool、TypeId，以及元素满足约束的 Option、Result、Vec、数组和元组提供适用实现。`#[derive(Print)]` 对结构体打印 `Name { field: ..., ... }`，对枚举打印变体名加载荷。默认整数十进制；bool 输出 `true` / `false`；string 输出内容本身；`NaN` / `inf` / `-inf` 按这些字面打印。

### `IntoIter` / `Iter`

<!-- docs-example: parse -->
```gugu
trait IntoIter {
    type Item
    type Iter
    fn into_iter(self) Iter
}

trait Iter {
    type Item
    fn next(self: &Self) Option[Item]
}
```

`IntoIter::Iter` 必须实现 Iter，且 `Iter::Item` 与 `IntoIter::Item` 相同，否则该 impl 非法。`for x in xs` 是 `let it = xs.into_iter()` 再循环 `it.next()`。xs 按[值传递](passing.md)规则传入 `into_iter`。`[T; N]` 与 `&[T]` 的语言 impl 不先复制整个数组，游标按索引逐个产生元素的语义副本。遍历切片或数组引用时在进入循环前确定存储和长度；循环体重新绑定原变量不改变遍历对象，通过别名修改尚未读取的元素则仍然可见。Range 由语言提供 IntoIter。

遍历数组中的一行时，选行下标只在进入循环前求值一次。例如 `for n in rows[i]` 中，循环体给 `i` 赋新值不切换行；修改原来那行尚未读取的元素，后续迭代仍能看到新值。

标准集合的 IntoIter/Iter 实现捕获创建时快照并逐项产生语义副本；创建迭代器后的集合修改不会改变该迭代器观察到的序列，具体封存与分离成本见[标准库 · 集合与 Hash](standard-library.md#collections-and-hash)。

`BTreeMap[K, V].keys()` 与 `values()` 分别返回 `BTreeMapKeys[K, V]` 与 `BTreeMapValues[K, V]`。两种快照游标都实现 `Iter` 和 `IntoIter`，沿用同一张表的键升序，分别产生各条目的键或值，不去重也不按值重新排序。创建游标不提前遍历；每次 `next()` 只产生所需字段的语义副本，不要求 `Clone`。复制已前进的游标不影响原游标，耗尽后重复读取返回 `None`。

`HashMap[K, V]` 与 `SecureHashMap[K, V]` 的 `keys()`、`values()` 分别返回相同的 `HashMapKeys[K, V]`、`HashMapValues[K, V]`。它们同样实现 `Iter` 和 `IntoIter`，与同一快照的 `iter()` 按相同条目次序读取键或值，但哈希表不承诺全局排序或不同表的相同次序。只复制所需字段，不提前收集条目或构造新哈希器。重复值分别保留，值本身为 `None` 时返回 `Some(None)`；游标普通复制后各自继续读取，耗尽后保持 `None`。

`std.iter.empty::[T]()` 创建 `Empty[T]`，不产生任何元素。`std.iter.once(value)` 创建 `Once[T]`，首次 `next()` 或 `next_back()` 返回 `Some(value)`，两端共享同一个未读项，以后均返回 `None`。若传入的值本身是 `None`，首次结果为 `Some(None)`，不是耗尽。两者都实现 `Iter` 和 `IntoIter`，无需先创建集合，也不要求元素实现 `Clone` 或 `Default`。复制游标后两份各自从复制时的位置继续；耗尽后的副本也不再产生元素。

`Empty[T]` 与 `Once[T]` 还提供固有的 `len() -> int`、`is_empty() -> bool`、`get(offset: int) -> Option[T]` 与 `next_back() -> Option[T]`。长度是未读项数（0 或 1）；非空时仅下标 0 返回该项的语义副本，其它下标（包括负数）返回 `None`。长度和查询不消耗任何项，也不调用元素的 `Clone`；任一端成功消费后长度为 0，查询和两端读取均不再产生元素。这些是具体游标的固有方法，不改变 `Iter` 的接口。

`std.iter.repeat_n(value, count)` 创建有限的 `RepeatN[T]` 源，恰好产生 `count` 个 `value` 的普通语义副本，不要求 `T: Clone` 或 `T: Default`。负计数在构造时 panic；零次重复仍按正常函数调用规则求值 `value`，但不产生元素。构造与 `len`、`is_empty`、`get`、`next`、`next_back` 均相对于计数为 O(1)，不创建随计数增长的集合。长度为未读项数；`get(offset)` 只在 `0 <= offset < len()` 时返回 `Some(value)`，不消费元素。任一端成功读取只减少一次共享的剩余计数，耗尽后持续返回 `None`。普通复制（包括 `into_iter()`）从复制时的位置独立推进，借用同一游标共享位置；载荷内部的共享身份遵循普通传值规则。如果载荷自身为 `None`，实际元素仍为 `Some(None)`。`RepeatN[T]` 实现 `Iter` 与 `IntoIter`，可直接使用 `IterExt` 适配器；不改变通用迭代接口。

`Option[T]` 实现 `IntoIter` 而不是 `Iter`；`into_iter()` 和固有的 `iter()` 均复用 `Once[T]` 游标，保存当前外层可选值的语义副本。`None` 立即耗尽，`Some(value)` 只产生一次 `value`；复制游标各自推进，原 Option 槽不会因为直接 `for` 遍历而被清空。`Some(None)` 仍产生一个实际元素。可在所得游标上使用 `IterExt`，不要求载荷实现额外接口。

`Result[T, E]` 也实现 `IntoIter` 而不是 `Iter`。通过 `into_iter()`、`iter()` 或直接 `for` 显式遍历时，复用 `Once[T]` 保存 `ok()` 得到的可选成功值，`Ok(value)` 至多产生一次该值，`Err(error)` 立即耗尽；`Ok(None)` 仍为实际元素。此操作不传播错误、不修改原 Result 槽，也不要求成功值或错误载荷实现额外接口。

`std.iter.IterExt[T]` 为所有 `Iter::Item = T` 的迭代器提供以下方法，用户自定义迭代器也自动获得这些方法。适配和消费从当前游标开始，按值传入迭代器，不改变原迭代器的值游标；底层共享状态仍遵守该迭代器自身的语义。

- `map(fn(T) U)` 与 `filter(fn(T) bool)` 返回同时实现 `Iter` 和 `IntoIter` 的惰性适配器；创建时不调用回调，不提前遍历。
- `inspect(fn(T))` 返回同时实现 `Iter` 和 `IntoIter` 的惰性适配器。每次 `next()` 读取一次上游；遇到 `Some(value)` 时先按值调用一次回调，再产生该元素。遇到 `None` 时不调用回调，也不阻止后续读取。
- `for_each(fn(T))` 按顺序为每个取到的元素调用一次回调，读到第一个 `None` 就停止，返回 `()`。空序列不调用回调。两个方法都把 `Some(None)` 当作实际元素处理。
- `filter_map(fn(T) Option[U])` 惰性转换并筛选元素，同时实现 `Iter` 和 `IntoIter`。每次 `next()` 依次转换上游元素，跳过回调返回的 `None`，遇到首个 `Some(value)` 就产生其中的 `value`。上游本次返回 `None` 时立即停止本次读取，不会主动跨过上游的暂停。
- `flat_map(fn(T) J)` 要求 `J: Iter`，惰性地把每个输入转换成一个迭代器，按顺序产生其中的 `J::Item`。返回值同时实现 `Iter` 和 `IntoIter`。创建时不读取上游，也不调用转换。每次只保存一个内层游标，当前游标首次返回 `None` 时丢弃它，继续处理下一个输入。内层返回 `Some(None)` 仍是实际元素。上游自身返回 `None` 时，本次 `next()` 返回 `None`，下次仍可继续读取上游。
- `find_map(fn(T) Option[U])` 返回首个成功转换的 `Some(value)`，没有时返回 `None`，等价于对 `filter_map` 的结果调用一次 `next()`。两者都只对实际取到的元素调用一次回调；若 U 本身是可选值，`Some(None)` 仍算成功转换。
- `map_while(fn(T) Option[U])` 惰性转换前缀，返回同时实现 `Iter` 和 `IntoIter` 的适配器。每次 `next()` 最多读一个上游元素。回调返回 `Some(value)` 就产生该值，返回 `None` 则从此停止读取上游。它与 `filter_map` 不同，不会跳过回调拒绝的元素去找下一项。上游自身暂时返回 `None` 时不调用回调，下次仍能继续。若 U 是可选值，`Some(None)` 仍产生一个元素。
- `enumerate()` 返回同时实现 `Iter` 和 `IntoIter` 的惰性适配器，按顺序产生 `(int, T)`。在当前游标处从 0 开始编号，每次 `next()` 最多读取一个上游结果。只对实际产生的元素递增编号；若上游返回 `None` 后又恢复，编号接续上一个元素。
- `zip(other)` 将当前游标和类型为 `J: Iter` 的迭代器按顺序配对，返回同时实现 `Iter` 和 `IntoIter` 的惰性适配器，元素为 `(T, J::Item)`。创建时不读取两端。每次先读取左侧，取到元素才读取右侧。任一端首次返回 `None` 后不再读取两端；若先结束的是右侧，最后一次读取的左侧元素不会产生配对。
- `peekable()` 返回实现 `Iter` 和 `IntoIter` 的惰性适配器 `Peekable[I, T]`。`peek()` 按值查看下一个 `Option[T]`，同一位置只读一次上游。`next_if(fn(T) bool)` 仅在有元素时调用谓词，匹配则取出该元素，不匹配则返回 `None` 并保留它。上游返回的 `None` 也缓存到下一次 `next()`，再读时上游仍可能恢复。`Some(None)` 是实际元素，也会交给谓词。
- `fuse()` 将首次 `None` 固定为永久结束，之后的 `next()` 不再读取上游。惰性适配器 `Fuse[I]` 同时实现 `Iter` 与 `IntoIter`，保留元素类型。`Some(None)` 是实际元素，不会触发结束。
- `skip(n)` 惰性跳过前 `n` 个元素，`take(n)` 惰性产生至多 `n` 个元素。两者同时实现 `Iter` 和 `IntoIter`，按实际取到的元素计数，创建时不读取上游。上游返回 `None` 时，本次 `next()` 立即返回 `None`；`take` 达到上限后不再读取上游。`n` 是非负 `int`，负数在创建适配器时 panic。
- `step_by(n)` 从当前游标起，惰性产生相对下标为 `0`、`n`、`2n` 等的元素，同时实现 `Iter` 和 `IntoIter`。步长必须是正 `int`，否则在读取上游之前 panic。只有成功读取的元素才计入步长；若上游短暂返回 `None`，当次 `next()` 返回 `None`，再次调用时继续此前还未跳完的距离。
- `skip_while(fn(T) bool)` 和 `take_while(fn(T) bool)` 返回同时实现 `Iter` 和 `IntoIter` 的惰性适配器。两者从当前游标起逐个判断前缀，谓词对每个检查的元素只调用一次，遇到首个 `false` 后不再调用。`skip_while` 从该元素开始返回剩余元素；`take_while` 不返回该元素，且从此不再读取上游。上游先返回 `None` 时，本次读取结束，若之后恢复则继续原来的判断。
- `any(fn(T) bool)` 在首个匹配处返回 `true`，遍历结束仍未匹配则返回 `false`。`all(fn(T) bool)` 在首个不匹配处返回 `false`，否则返回 `true`。
- `find(fn(T) bool)` 返回 `Option[T]`：首个匹配元素的 `Some(value)`，或没有匹配时的 `None`。若元素本身是 `None`，匹配时返回 `Some(None)`。
- `nth(n)` 返回当前游标起下标为 `n` 的元素，`position(fn(T) bool)` 返回第一个匹配元素的相对下标。下标为从 0 开始的 `int`，无对应结果时返回 `None`。负数下标在读取上游之前 panic。两者找到结果立即停止，谓词对实际取到的每项只调用一次。
- `count()` 返回剩余元素数（`int`），`last()` 返回最后一项（`Option[T]`）。空序列分别返回 `0` 和 `None`。这四个方法均以首次读到的 `None` 为结束；元素本身为可选值时，`Some(None)` 仍占一个位置。
- `fold(initial, fn(A, T) A)` 顺序折叠剩余元素，空序列返回初始值。
- `try_fold(initial, fn(A, T) Result[A, E])` 依次用 `Ok` 中的值更新累积结果，读到第一个 `None` 时返回 `Ok(结果)`。空序列返回 `Ok(initial)`。
- `try_for_each(fn(T) Result[(), E])` 顺序访问元素，读到第一个 `None` 时返回 `Ok(())`。两种操作都在回调首次返回 `Err` 时立即返回该错误，不再读取上游。错误值本身为 `None` 仍是错误。
- `reduce(fn(T, T) T)` 取首项为初值，从左向右合并后续元素。空序列返回 `None`；非空序列返回 `Some(结果)`，只有一项时原样返回 `Some(首项)`。从当前游标到首次读到 `None` 共取到 `n` 项时，回调恰好调用 `max(0, n - 1)` 次。元素本身为 `None` 不代表遍历结束。
- `partition(fn(T) bool)` 返回 `(Vec[T], Vec[T])`，第一组收集谓词为 `true` 的元素，第二组收集其余元素，组内保持输入顺序。只从当前游标读取一次，遇到首个 `None` 即停止；每个读到的元素只调用一次谓词。两个向量相互独立，空序列返回两个空向量，不要求 `T` 实现 `Default` 或 `Clone`。
- `collect()` 顺序收集为 `Vec[T]`，读到第一个 `None` 即停止，不为预估长度重读上游。元素按传值规则保存，不要求 `Default` 或 `Clone`；例如 `Some(None)` 会收集成一个值为 `None` 的元素。

`any`、`all`、`find` 按遍历顺序对每个取出的元素调用一次谓词，结果确定后不再调用 `next()` 或谓词。空序列不调用谓词，三者依次返回 `false`、`true`、`None`。

`inspect`、`map`、`filter`、`filter_map`、`flat_map` 和 `map_while` 保存完整回调值，包括闭包的捕获环境。每次 `next()` 按遍历顺序调用保存的回调；对捕获变量的修改遵守普通闭包的共享槽语义，不能因回调经泛型字段保存而丢失。

关联类型投影在整个 `impl` 作用域使用其泛型约束：`impl[I: Iter] IterExt[I::Item] for I` 的 trait 实参、关联类型和方法签名都能解析 `I::Item`，不要求把同一约束重复写在方法上。同一泛型列表中后续参数的约束也能引用该投影，例如 `J: Consumer[I::Item]`。

### `Try` {#try}

<!-- docs-example: parse -->
```gugu
trait Try {
    type Value
    type Error
    fn branch(self) Result[Value, Error]
    fn from_value(v: Value) Self
    fn from_error(e: Error) Self
}
```

`expr?` = `match expr.branch() { Ok(v) => v, Err(e) => 把 from_error(e) 交给最内层出口 }`。出口是：最内层 `try` 块（该块表达式的结果），否则最内层具名函数或闭包的 `return`。没有 `From` 式转换。出口处的 `Try::Error` 必须与操作数的 `Try::Error` 相同（对 `Option` 两边都是 `()`）。

`Result[T, E]`：`Value = T`、`Error = E`，`from_value` 是 `Ok`，`from_error` 是 `Err`。`Option[T]`：`Value = T`、`Error = ()`，`from_value` 是 `Some`，`from_error(())` 是 `None`。

`try` 块见 [表达式](expressions.md)。

### `Index`

<!-- docs-example: parse -->
```gugu
trait Index {
    type Output
    fn index(self: &Self, i: int) Output
    fn index_set(self: &Self, i: int, v: Output)
}
```

仅用户类型。`a[i]` 调 `index`；`a[i] = v` 调 `index_set`。`[T; N]`、`&[T]`、`Vec[T]`、`string` 不走此 trait。

### `Fn` / `Eq` / `Ord` / `Hash` / 稳定键 marker / `Clone`

`Fn(T) U` 见 [函数](functions.md)，不能用户 `impl`。`Any` 见下，同样不能用户 `impl`。

<!-- docs-example: parse -->
```gugu
trait Eq {
    fn eq(self: &Self, other: &Self) bool
}

trait Ord {
    fn cmp(self: &Self, other: &Self) int // <0 / 0 / >0
}
```

泛型 `K: Eq` / `K: Ord` 的比较同样派发到具体 K 的实现，而不是比较存储位。`a != b` 是 `eq` 的逻辑取反；`<`、`<=`、`>`、`>=` 分别测试 `cmp` 结果相对零的关系。内建标量与 string 的显式 `eq` / `cmp` 调用与对应运算符一致。

`std.cmp.min_by_key` 和 `max_by_key` 对两个 `T` 值选择较小或较大键的输入。取键回调为 `F: Fn(&T) K`，按先左后右的顺序各调用一次，比较两个结果一次。只要求 `K: Ord`，不要求 `T: Ord` 或任一类型实现 `Clone`；返回值遵循普通传值规则。键相等时 `min_by_key` 返回左侧，`max_by_key` 返回右侧，与 `min` 和 `max` 一致。

`std.cmp.min_max_by_key` 使用相同的取键顺序与约束，只比较两个键一次，按键非降序返回两个原值 `(T, T)`。若键相等，返回 `(left, right)`，不会丢弃任一输入。

内建元组和数组比较递归比较元素：Eq 要求所有元素相等，Ord 按元素顺序作词典序比较，以第一个不等元素决定结果；空元组和空数组相等。Option、Result 先按变体声明顺序比较变体，同变体再按载荷字段顺序比较。嵌套 string 比较文本内容，而非 backing 地址。上述规则同样适用于泛型 trait 调用和集合键，不依赖聚合的大小、ABI 车道或存储地址。

`Option`、`Result`、数组和元组的 `Clone` 逐元素调用对应实现并保留变体或形状，包含用户自定义实现；不能用浅复制替代元素的 `clone`。`Vec[T]` 和 `SmallVec[T, N]` 的 `Clone` 先取得元素快照，再按下标从小到大各调用一次 `T.clone`，创建独立集合。`Deque[T]` 从队首到队尾采用同一规则。即使元素的 `clone` 通过别名修改原集合，仍以克隆开始时的序列为准。`Vec` 的 `Eq` 按长度与元素序列比较。`Vec` 的 `Print` 与 `Debug` 都要求 `T: Debug`，使用 `[元素, ...]` 的结构化表示；嵌套集合遵守同一约束。缺少元素实现时，诊断指出具体元素类型和缺少的 trait。方法调用与 UFCS 接收者在当前引用层没有匹配实现时继续自动解引用；只有匹配的实现缺少约束时才报告该约束错误。

`BinaryHeap[T]` 在 `T: Ord + Clone` 时实现 `Clone`。克隆先保留原堆的元素快照，对每项调用一次元素的 `clone`，再用 O(len) 次比较把结果建成独立的最大堆。即使自定义克隆改变了元素的优先级，副本也按克隆后的值排序；等优先级的元素分别保留，不保证它们的弹出次序。向任一堆添加或弹出元素不改变另一堆，元素内部的共享由其 `Clone` 决定。普通赋值仍共享堆句柄。

`std.cmp.Reverse[T]` 在 `T: Clone` 时实现 `Clone`。克隆恰好调用一次载荷的 `Clone`，用它返回的值构造新的反序包装，不比较载荷，也不要求 `Eq` 或 `Ord`。普通赋值仍按传值规则复制，不调用载荷的 `Clone`。

`std.cmp.Reverse[T]` 在 `T: Debug` 时实现 `Debug`。它按单字段结构显示原始载荷，例如紧凑格式为 `Reverse { value: 3 }`；展开格式也保留类型名和 `value` 字段。每次显示把原始载荷交给它自己的 `Debug` 恰好一次，不要求载荷实现 `Print`、`Clone`、`Eq` 或 `Ord`。此实现不提供 `Print`，也不改变包装的比较语义。

`Hash` 把值的语义字段馈送给调用方选择的 hasher；相等值必须产生相同输入。`Hasher` 与 `Formatter` 都是预导入的标准库名义类型，写入方法随 `std.hash` 与 `std.fmt` 提供。`Hasher::with_seed(uint)` 创建确定性 FoldHash-fast 状态；`write_int`、`write_uint`、`write_bool`、`write_char`、`write_str`、`write_bytes` 追加规范字节流，`finish() uint` 可重复读取且不封闭后续写入。具体编码见[标准库](standard-library.md#collections-and-hash)。用户 `impl Hash` 可调用这些方法，也可通过 `self.field.hash(hasher)` 递归馈送。

```text
trait Hash {
    fn hash(self: &Self, hasher: &Hasher)
}

trait Default {
    fn default() Self
}
```

`Default` 是无接收者的关联函数，可用 `int::default()` 指明类型，或由期望类型确定 `Default::default()` 的 `Self`。`Option[T]` 的 `default` 是 `None`，不要求 `T: Default`。`Result` 没有 `Default`。`()`、`bool`、整数、`char`、`string` 的默认值分别为 `()`、`false`、`0`、`'\0'`、空字符串。数组与元组在每个元素都有 `Default` 时有 `Default`。定长数组按下标从小到大为每个元素分别调用一次 `default`，不能构造一次再复制；长度为零时同样要求元素满足约束，但不调用它的实现。
元组也按下标从小到大分别调用元素的 `default`，包括多次出现的同一类型。嵌套数组与元组递归遵守这个次序；`Option[T]` 仍只构造 `None`。

`Option[T].map_or_default(f)` 与 `Result[T, E].map_or_default(f)` 接受返回 `U` 的转换函数。对于 `Some(value)` 或 `Ok(value)` 只调用一次 `f(value)`；对于 `None` 或 `Err(error)` 不转换载荷，而是调用一次 `U::default()`。只要求结果类型 `U: Default`，不要求 `T` 或 `E` 实现 `Default`。结果直接是 `U`；`Some(None)` 和 `Ok(None)` 仍把实际载荷 `None` 传给 `f`。

`std.cmp.Reverse[T]` 在 `T: Default` 时实现 `Default`。每次构造恰好调用一次 `T::default()`，把返回值原样放进 `value`。不比较或克隆载荷，不要求 `Eq`、`Ord` 或 `Clone`。嵌套的反序包装和由反序包装组成的数组同样适用。

`Vec[T]`、`Deque[T]` 和 `SmallVec[T, N]` 的 `default()` 与各自的 `new()` 等价：每次创建独立的空集合，不构造元素，也不要求 `T: Default`。`SmallVec` 保留类型指定的内联容量 `N`，包括零容量。两个默认构造的集合不会因为修改其中一个而改变另一个；普通赋值仍只复制共享句柄。

`Print` 与 `Debug` 覆盖 `()`、`bool`、整数、浮点、`char`、`string`、`TypeId`，以及元素满足 `Debug` 的 `Option`、`Result`、数组和元组；聚合的默认输出同样采用结构化调试表示。`Hash` 覆盖 `()`、bool、整数、char、string、Bytes、`TypeId`，并在元素满足 `Hash` 时覆盖 `Option`、`Result`、定长数组和元组；即使数组长度为零也要求元素满足 `Hash`。浮点不满足 `Hash`。`Binary`、`Octal`、`LowerHex`、`UpperHex` 只覆盖整数；`LowerExp` 与 `UpperExp` 只覆盖浮点。`Error` 由具体错误类型自行实现，编译器不提供覆盖用户 impl 的内建实现。

标准库提供 `impl[T: Print] Print for &T` 与 `impl[T: Debug] Debug for &T`，通过引用转发到被引用值的对应实现，保留同一个 `Formatter`。因此 `println(&value)` 与 `println(value)` 的文本一致，多层引用和泛型参数同样适用；引用不会让缺少 `Print` 或 `Debug` 的类型获得该能力。

`StableHash` 与 `StableOrd` 是没有方法的 unsafe marker trait：前者承诺该值副本的 Eq 与 Hash 可观察结果不能通过外部别名改变，后者对 Ord 作同一承诺。它们不使用 trait 继承；集合约束分别显式写成 `K: Eq + Hash + StableHash` 与 `K: Ord + StableOrd`。

`std.cmp.Reverse[T]` 只反转比较操作数，按值转发载荷的哈希；当 `T: Eq + Hash + StableHash` 或 `T: Ord + StableOrd` 时分别实现对应稳定键 marker，两个条件独立。包装自身不会把缺少相应稳定性承诺的载荷变成稳定键。

编译器或标准库为标量、string、Bytes、Path 与 OsString 和其它内建不可变值提供 marker impl。`Bytes` 对快照区间内的原始 byte 实现 `Eq`、`Ord` 与 `Hash`；其稳定键契约来自不可变 backing，不能推广到可写切片。Path 与 OsString 封装不可变原生路径快照，遵循相同的稳定键契约；各目标的键比较与 hash 规范见[标准库](standard-library.md)。`#[derive(StableHash)]` 要求本类型同时 derive Eq 与 Hash 且每个参与字段都实现 StableHash；`#[derive(StableOrd)]` 对称地要求 Ord 与 StableOrd。COW 字段在复制进键槽时封存 backing。含可变身份句柄或资源字段的类型不能安全 derive；若其 Eq/Hash/Ord 只观察不会变化的身份或其它稳定状态，作者可以显式承担 unsafe impl 契约。

`==` `!=` 对用户类型走 `Eq`；`<` 等走 `Ord`。`#[derive(Clone)]`、`#[derive(Eq)]`、`#[derive(Ord)]`、`#[derive(Hash)]`、`#[derive(StableHash)]`、`#[derive(StableOrd)]` 与 `#[derive(Print)]` 要求所有参与字段都实现对应 trait；稳定键 marker 的额外派生约束见上。`Ord` 必须是全序，Hash 必须与 Eq 一致。`float` 的比较是内置 IEEE，语言不提供 `Ord`、`Hash` 或稳定键 marker；用户也不能给 `float` 写固有 impl（固有 impl 只能写在该类型的定义模块）。含浮点字段不能派生 Eq、Ord、Hash 或稳定键 marker。`TypeId` 的比较由编译器按编号直接做，并提供 Eq、Ord、Hash、StableHash 与 StableOrd。数组与元组：编译器生成适用的 Clone、Eq、Ord、Hash、StableHash、StableOrd、Print 与 Debug（元素满足约束时）；元素都有 `Default` 时也生成 `Default`。`Clone` 见 [传递](passing.md)。

派生 `Eq` 按声明顺序比较全部有效字段；枚举先区分变体，不同变体不相等。派生 `Ord` 对结构体和同一枚举变体按字段声明顺序作词典序比较，不同变体按声明顺序比较。派生 `Hash` 按字段声明顺序馈送字段值，并为枚举变体馈送区分变体的标签。派生 `StableHash` / `StableOrd` 只生成对应的 unsafe marker impl，不代替 `Eq` + `Hash` 或 `Ord`；前置派生缺失时必须拒绝。派生 `Clone` 逐字段调用对应实现并重建同一类型、同一变体，不能以普通值复制替代字段的自定义 clone。派生 `Print` 逐字段调用 Print；newtype 与元组变体使用 `Name(...)`，具名字段使用 `Name { field: ... }`，无载荷变体只输出变体名。`cfg` 排除的字段和变体不参与派生。泛型派生保留声明已有约束，并要求实际参与字段的类型实现所派生的接口；约束只作用于该 impl，不限制类型自身的构造。未用于有效字段的类型参数不增加约束；例如 `Option[T]` 字段的 `Print` 约束按该类型的实现要求 `T: Debug`。字段不满足派生约束时，诊断必须标出字段声明、字段名及缺失的接口。派生实现与显式实现遵守相同的重叠检查规则。

派生排序遇到元组、数组、`Option` 或 `Result` 字段时，递归调用元素的 `Ord`，保留元素自定义的排序规则。元组与数组采用词典序，`Some` 小于 `None`，`Ok` 小于 `Err`；相同变体只比较其活动载荷，首个非零比较结果结束本次排序。

### `Any`

<!-- docs-example: parse -->
```gugu
trait Any {
    fn type_of(self: &Self) TypeId
}
```

编译器认识的 lang item（按名字挂钩的标准库项，见 [概述 · 术语](overview.md#terminology)），用户不能重新声明、不能手写肯定或否定 impl。编译器给所有拥有 `TypeId` 的类型生成 impl；语言对 `!` 与 `MaybeUninit[T]` 写 `impl !Any`。方法不能是泛型的，否则不能 `dyn Any`。`is` / `downcast` / `downcast_copy` 是 `dyn Any` 的固有方法，见 [类型 · TypeId](types.md)。

## `impl`

```text
impl Point {
    fn origin() Point = Point { x: 0, y: 0 }
    fn len(self) float = ...
}

impl Vec[T] {
    fn new() Vec[T] = ...
    fn push(self, x: T) { ... }
}
```

路径规则：

- **值后面用 `.`：** 字段、方法。`p.x`、`p.len()`、`v.push(x)`、模块项 `std.io.print`、`green.bar`。没有 `()` 的 `.len` 是字段，不是方法。
- **类型后面用 `::`：** 关联函数（无 `self`）以及从类型出发的 UFCS。`Vec::new()`、`Vec[int]::new()`、`Point::origin()`、`Point::len(p)`。禁止 `Vec::[int]::new()`；显式类型实参贴在类型名上。
- **没有把模块改成 `::`。** `use std.io` 仍是点分路径。类型上的 `::` 只接在类型名（可带 `[实参]`）后面。

这样 `Vec::new` 和 `v.new` 不会混：前者是静态构造，后者会去找值 `v` 上名叫 `new` 的方法（通常没有）。

- `impl Type { ... }` 给类型挂固有方法与关联函数。同一类型可以有多块固有 `impl`，合并看待。**固有 impl 只能写在该类型的定义模块**（`int` / `Vec` 等语言类型由标准库或编译器；`string` 的定义模块是 `std.text`，`Option` 和 `Result` 分别由 `std.option` 和 `std.result` 定义）。其它模块要给已有类型加方法，只能 `impl Trait for Type`。
- 类型参数：出现在 Self 或 trait 实参里的 `T` 由此引入，写作 `impl Vec[T]`、`impl Print for Foo[T]`。blanket `impl Trait for T` 必须写成 `impl[T] Trait for T`（可带约束 `impl[T: Print] Trait for T`）。`comptime` 参数同样写在 `impl[...]` 里。
- 名义类型及数组的 trait impl 可以绑定 comptime 参数，例如 `impl[T, comptime N: int] IntoIter for SmallVec[T, N]`；N 从接收类型的实参或数组长度匹配，参与方法单态化和关联类型替换。重叠及具体性检查同时比较类型实参与 comptime 值，不能忽略 N，也不能因两个 impl 使用不同参数名而漏报重叠。
- 带 `self` 的是方法：`p.len()` 与 `Point::len(p)` 等价（UFCS）。没有隐式 `this`；`self` 必须是第一个参数。
- 不带 `self` 的是关联函数：`Vec::new()` / `Vec[int]::new()`，没有接收者。能从上下文推断时 `let v: Vec[int] = Vec::new()` 即可。
- `impl Trait for Type` 给类型实现接口。
- 固有方法默认模块私有，跨模块要 `pub fn`。`pub trait` 的方法全部公开；`impl Trait for Type` 不能改方法可见性。
- 方法调用默认静态分发、单态化、可内联。
- 只有写成 `dyn Print` 才走 vtable。哪些 trait 能 `dyn` 见 [类型](types.md)。
- 语言可以对 `dyn Trait` 写固有 impl（`impl dyn Any`）。用户不能给 `dyn Trait` 写固有方法。语言为数组和元组生成的 `Clone` / `Eq` / `Ord` / `Print` 视为定义处 impl，用户不能再写一份重叠的固有 impl。
- 关联类型与关联常量都走 `::`：`Iter::Item`、`Dim::N`。在 impl 里写 `type Output = Point`、`const N = 4`；在签名里用 `Self::Output` / `Self::N`，不要靠裸名。

关联调用遵循[类型路径的分段泛型规则](types.md)。`Self` 在关联项签名和函数体中都指当前实现的完整 Self 类型，可以直接用于构造该类型。

例如在 `impl[T] Point[T]` 中，记录结构体可写 `Self { x }`，元组结构体可写 `Self(x)`。若实现的是枚举，则可以写 `Self::Zero`、`Self::One(x)`、`Self::Pair { left, right }`。这些路径同样可用于 `let` 和 `match` 模式。类型与 `comptime` 实参已由实现头给出，不必也不能附在构造式的 `Self` 后。

`self` 的类型可以写 `self`、`self: Point`、`self: &Point`。按值 `self` 拷贝接收者；`&Point` 按引用。句柄类型（`Vec`）的方法接 `self` 就是拷贝句柄，能 `push` 到同一块载荷。大位结构体应接 `&Self`。

查找方法时，从原接收者开始逐层解引用。若某层只有形状匹配但不满足约束的泛型 trait 实现，继续查找下一层；所有层都没有适用方法时才报告缺少的约束。该规则同时适用于点调用和 trait 的 UFCS 调用。当前层已有可用方法时不跳到内层；当前层有多个可用 trait 方法导致的歧义也不能靠解引用绕过。

普通点调用找不到方法时，若接收者类型已经确定，编译器可提示一个拼写相近、参数个数相符的固有方法，例如 `values.puhs(2)` 提示 `push`。候选按实际接收者、可见性和实现约束筛选；不会把无 `self` 的关联函数当成方法。存在多个合适名称时不猜测。提示只作参考，不会替换调用或跳过实参的独立检查。

选择固有方法时，只需检查接收者类型匹配且含有所查名称的 `impl` 的约束。给同一类型增加另一个名称的有条件方法，不会使原有调用也要求那个条件。同名候选仍须满足自身约束；没有适用的固有方法时，才继续查找 trait 方法。

方法查找不会为了消歧而提前固定数字字面量的类型。若某个实现要求接收者满足另一 trait，而接收者已知的外层类型不可能满足该约束，即使其内部还有未定类型，也应排除该实现。例如给 `Option[T]` 实现了带 `find` 的 trait 后，`Some(1).find()` 不会仅因整数宽度未定就与要求 `Iter` 的扩展方法冲突。约束仍可能成立时必须保留候选，不能凭未定的类型参数消除真实歧义。

自动借用按选中方法的接收者类型决定：当 `Self = &T` 且方法接收 `&Self` 时，借用的是引用槽，形成 `&&T`；不能因为原接收者已经是引用就跳过这层借用。

调用方与 impl 中的泛型参数各自独立，即使同名也不能互相捕获。例如在 `fn inspect[T](value: &Option[T])` 中选择 `impl[T] Trait for &T` 时，实现参数绑定为完整的 `Option[T]`，其中的 `T` 仍指调用方参数。

这条规则也适用于 trait 的实参和归一化后的关联类型。例如 `fn count_two[I: Iter](source: I) int = source.take(2).count()` 中的 `I` 改用其它名称不改变结果。一个实现中只出现在 trait 实参里的参数仍可由这些实参确定，但不能把调用方尚未确定的类型或数组长度当作实现的新参数来匹配。

```text
impl Dim for [int; 4] {
    const N = 4
}

impl Add[Point] for Point {
    type Output = Point
    fn add(self, rhs: Point) Point = ...
}

impl Print for Foo[T] {
    fn print(self: &Self, out: &Formatter) { ... }
}

impl Print for Foo[string] {
    fn print(self: &Self, out: &Formatter) { ... }
}
```

## 约束 {#trait-bounds}

如果泛型函数只需判断元素是否相等，可以只声明 `T: Eq`，不必加上比较顺序所需的 `Ord`。完整示例见[用同一段泛型代码统计变化](../guide/getting-started.md#count-sample-changes)。

```gugu
use std.fmt.{Formatter}

fn dump[T: Print](x: T) {
    let out = Formatter::new()
    x.print(&out)
}
```

多个约束用 `+`：`T: Print + Clone`。可调用约束写成 `F: Fn(int) int`：与函数类型同形，但 `Fn` 是内建约束（单态化），`fn(int) int` 是擦除句柄类型，二者不要混用。没有 `where` 子句。

`impl` 上的 `Fn` 约束在成员方法体和其中的闭包内同样有效，方法可直接调用类型为该参数的字段；调用成员方法时必须满足该约束。同一参数的多个 `Fn` 约束必须具有相同签名。

调用实参的可调用签名参与返回类型推断；由 `Fn` 输出确定的泛型类型在后续成员访问和链式调用中立即可用，不要求额外类型注解。

调用结果中的关联投影也要等相关实参确定后再比较。例如 `fn first[I: Iter](it: I) Option[I::Item] = it.next()` 可以直接用于需要 `Option[int]` 的位置，前提是传入的迭代器确实产生 `int`。若返回类型是 `(Option[I::Item], T)`，预期类型 `(Option[int], u8)` 仍能在检查实参时约束 `T`，不会等到整个结果确定后才检查整数字面量的范围。

如果返回值是函数句柄，签名中的关联投影也按此规则比较。比如 `I::Item` 确定为 `int` 时，`fn() Option[I::Item]` 和 `fn() Option[int]` 就是同一类型，不需要再次擦除函数句柄。

形参为 `Option[T]` 时，少传该实参或传入 `bool` 会分别报告数量或类型错误，不再附带 `T` 未确定的诊断。只传 `None` 且没有其它类型线索时，仍须显式确定 `T`。

没有约束的泛型参数在用到不存在的方法时必须在定义处或实例化处报错，禁止静默生成错误代码。

## 特化

允许重叠 impl，用**最具体者获胜**：

```text
impl Bar for Foo[T] { ... }
impl Bar for Foo[string] { ... }
```

`Foo[string]` 比 `Foo[T]` 更具体，`string` 走特化，其它 `T` 走通用 impl。

具体规则：

1. 闭世界：编译器看见全部 impl。不需要 Rust 孤儿规则来保证连贯性；用户可以给 `int` 实现自己的 trait，也可以给自己的类型实现 `std` 的 trait。以整数字面量初始化且没有其它类型约束的绑定按 `int` 查找方法，和显式标注 `int` 的绑定一样可以直接调用可见的用户 trait 方法。
2. 两个 impl 都能匹配时，必须能比较具体性。impl B 比 impl A 更具体，当且仅当：把 A 的类型参数换成某些类型之后，A 的 Self 与 trait 实参能与 B 重合，而反过来（把 B 的参数代入 A）做不到。因此被泛型参数占据的位置更少、出现更多具体类型构造器的更具体。例：`impl Bar for Foo[T]` 经 `T = string` 得到 `impl Bar for Foo[string]`，反过来不行，故后者更具体。
3. 无法比较则**编译错误**，不能靠声明顺序。典型是交叉重叠：`impl Trait for Foo[T: A]` 与 `impl Trait for Foo[T: B]`，而某类型同时是 A 和 B。没有单独的 `where` 子句；约束写在 `[T: Bound]` 里。
4. 特化可以改方法体，不能改方法签名、关联类型与关联常量（不一致是错误）。
5. `dyn Trait` 的 vtable 按**该具体类型选中的最具体 impl** 生成。
6. 否定 impl 见下。

特化是类型系统的一部分，不是优化提示。

## 否定 impl

```gugu
impl !Clone for chan[T] {}
impl !Clone for Join[T] {}
```

- 体必须为空。表示 `Self` **不得**实现该 trait。
- 与指向同一 `Self`（经替换后）的肯定 impl 并存是编译错误。
- 比它更泛的肯定 blanket 被它**挖掉**：`impl[T] Clone for Foo[T]` 与 `impl[U] !Clone for Foo[chan[U]]` 时，`Foo[chan[int]]` 不实现 `Clone`，其它 `Foo[T]`（如 `Foo[string]`）走肯定 impl。具体性规则与特化相同；挖不干净（交叉重叠）仍是硬错误。
- `T: Clone` 在否定 impl 匹配时不成立，错误必须指出否定 impl 的位置。
- 语言义务：`chan[T]`、`Join[T]` 必须有 `impl !Clone`。用户不能再给它们写肯定 `Clone`。语言对 `!`、`MaybeUninit[T]` 写 `impl !Any`；用户不能给其它类型写 `impl !Any`，也不能给 `!` / `MaybeUninit` 写肯定 `Any`。
- 否定 impl 不进 `dyn` vtable。不能写 `dyn !Clone`。

「不写 impl」仍然表示「没有肯定实现」；否定 impl 用来对抗 blanket 和把「禁止实现」写成闭世界事实。

## 接口实现的完整性与选择

trait 声明中的每个没有默认体的方法、关联类型和关联常量都必须由肯定 impl 提供；默认方法只在该 impl 没有同名实现时使用。impl 不能添加 trait 未声明的 trait 项，不能改变方法参数、返回类型、关联类型或关联常量的已解析类型，也不能改变公开可见性。

trait 实参、Self 类型和所有约束先完成类型替换，再检查 impl 是否匹配。约束本身必须良构且不能依赖运行时值；`comptime` 关联常量必须在选择该 impl 前求值。否定 impl 使匹配到的肯定实现失效，并参与与肯定 impl 相同的具体性比较。

一个操作符表达式先按[类型系统](types.md)确定左右操作数和期望输出，再查对应 trait；不会因为某个 trait 方法存在就改变内置 `bool` 短路、赋值、取引用、`async`、`select` 或 channel 操作。`Eq` / `Ord` 的实现必须在所有值上返回稳定结果；违反 trait 的数学约定属于程序错误，不会被运行时自动修复。

关联类型在使用处必须通过 `Trait::Name` 或已消歧的约束投影访问。两个约束产生的关联类型不自动相等；只有同一 trait 实例的同一关联类型，或显式类型约束证明相等时，才能作为相同类型使用。关联常量同理，不能通过运行时字段访问。

比较类型时，关联投影可使用当前位置已声明的泛型约束。例如 `fn first_two[I: Iter](it: I) Vec[I::Item] = it.take(2).collect()` 中，`I: Iter` 使 `Take[I]` 的迭代实现适用，其元素就是 `I::Item`。同样的规则适用于外层 `impl` 的约束。另一个参数 `J: Iter` 本身不能证明 `I::Item` 与 `J::Item` 相同。

固有方法的参数和返回类型也可以含有关联投影。例如 `Wrap[A]` 的方法返回 `A::Item` 时，调用 `Wrap[int]` 的该方法按 `int` 对应的实现确定返回类型，而不是从结果类型反推 `A`。

关联投影也能作为下一次投影的接收者。例如 `fn read[T: Source](x: T) T::Item` 连续调用两次时，第二次使用第一次的实际结果类型选择实现。如果输入是尚未定型的数值字面量，按[字面量推断规则](types.md)确定输入类型；每一步的接收者都必须实现 `Source`。

接收者的类型实参、数组元素和元组分量也遵守同一规则。如果 `read(x)` 的类型是 `bool`，那么 `read(Wrap { value: read(x) })` 在外层选择的是 `Wrap[bool]` 的实现，而不是 `x` 自身的实现。

检查泛型约束时，trait 实参中的关联类型投影先按实际类型参数归一化，再匹配实现。例如 `J: Consumer[I::Item]` 在 `I::Item = int` 时要求 `J: Consumer[int]`。

同一方法调用中，若候选实现和实例化签名带来相同的约束、假设与源码位置，只报告一次。不同调用点的错误分别保留。泛型 trait 的诊断包含实参，例如 `Key` 未满足 `Accept[int]` 与 `Accept[bool]` 时，这两条约束不会被合并。

类型诊断中的动态类型和关联类型投影也显示 trait 实参。例如把 `&dyn Choice[int]` 传给需要 `&dyn Choice[bool]` 的位置时，诊断区分 `Choice[int]` 和 `Choice[bool]`；`T: Select[int]` 的 `T::Item` 显示为 `<T as Select[int]>::Item`。这只影响错误说明，不改变类型身份或 `TypeId.name()`。

若实参已因未解析名称、缺少字段或方法等错误而没有有效类型，不再为该错误占位类型追加 trait 缺失诊断。例如 `println(45.absent())` 报告不存在的方法，而不要求为错误类型实现 `Print`。同一调用中其它已确定类型仍须满足各自的约束，包括元组内的其它元素。

声明中仍有无法唯一推断的类型变量时，报告推断失败，不再要求未知类型 `_` 实现某项 trait。例如单独的 `HashMap::new()` 不会为尚未确定的键类型逐条报告 `Eq`、`Hash` 与 `StableHash` 缺失。聚合中已知类型的约束仍独立检查；跳过未知元素并不表示它已满足约束，尤其不能据此让条件否定 impl 生效。

泛型实参出错时，先保留其它推断线索。例如 `both[T: Print](x: T, y: T)` 收到 `both(missing, Mark {})` 时，仍从第二个实参推断出 `T = Mark` 并检查 `Print`。仅因错误输入而无法确定的类型变量不再产生额外的推断或约束诊断；其它调用仍须独立完成推断。例如，`filter_map` 收到返回 `bool` 而非 `Option[U]` 的回调时，报告回调签名不匹配，不再额外报告由此无法推断 `U`。
选择实现时，候选 trait 的实参也必须先按已匹配的 Self 类型代入并归一化；语义检查与单态化使用相同规则。候选投影依赖的约束无法成立时，只排除该候选，不能遮蔽其它合法实现；例如某类型具有 `!Source` 时，依赖 `T::Item` 的 `T: Source` blanket 不影响该类型独立声明的具体 impl。约束证明与关联类型归一化之间形成的依赖环不能被视作成立的实现；不存在其它合法候选时，必须报告错误。

已受约束的 `T::Name` 只有在该约束集合能唯一确定 trait 实例时才形成投影。不同 trait 即使定义相同名字、并在某个具体实现中选用相同类型，也不能因此合并为一个候选。固有 impl 上的泛型约束与 trait impl 的约束一样，在成员选择时必须有证据；不能因为成员存在就跳过约束检查。

trait 解析完成后才生成单态化函数或 vtable。闭世界中任何两个肯定 impl、肯定与否定 impl 或 vtable 方法若产生无法比较的重叠，都是编译错误；声明顺序、链接顺序和优化级别不影响选择结果。
