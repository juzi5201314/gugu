# 值、句柄与资源

调用 `f(x)` 之后，函数里的修改会影响外面的 `x` 吗？先看传的是值还是引用，再看复制的值是否指向同一个对象。完整规则见[值、句柄与传递](../spec/passing.md)与[内存与对象模型](../spec/memory.md)。

## 位类型与拷贝

`int`、`bool` 和只含位类型的数组、结构体按位拷贝。下面的 `move_right` 修改的是参数 `p`，调用者的 `a` 保留原来的坐标：

```gugu
//! 比较原坐标和移动后的坐标。
use std.io

struct Point {
    x: int
    y: int
}

fn move_right(p: Point) Point {
    p.x += 1
    p
}

fn main() {
    let a = Point { x: 1, y: 2 }
    let b = move_right(a)
    io.println(a.x, " ", b.x)
}
```

<!-- docs-example: output -->
```text
1 2
```

超过 64 字节的按值位结构体触发 `large_copy` lint（`E0056`，默认 warn）：不是错误，但提示改传 `&T`。

## 引用 `&T`

要让函数改写调用者的变量，参数写成 `&T`，调用时显式传 `&变量名`。`&T` 既能读也能写，不需要单独的 `&mut T`。例如，把一组数加到已有的总数上：

```gugu
//! 通过引用更新总数。
use std.io

fn add_all(total: &int, xs: &[int]) {
    for x in xs {
        *total += x
    }
}

fn main() {
    let total = 10
    let xs = [1, 2, 3]
    add_all(&total, &xs)
    io.println(total)
}
```

<!-- docs-example: output -->
```text
16
```

`*total` 读写的是 `main` 里的 `total`，所以调用结束后能看到 `10 + 1 + 2 + 3` 的结果。`&xs` 在这里转成切片 `&[int]`，不用复制整个数组。如果引用在函数返回后仍然可用，Gugu 会自动延长它所指向的变量的寿命。

## 句柄类型

同样写 `let b = a`，修改 `b` 的内容是否会影响 `a`，取决于句柄的种类：

| `a` 的初值 | 复制后执行 | 结果 |
| --- | --- | --- |
| 字符串 `"hi"` | `b.push('!')` | `a` 仍是 `"hi"`，`b` 变成 `"hi!"` |
| 空的 `Vec[int]` | `b.push(7)` | `a.len()` 和 `b.len()` 都是 1，`a[0]` 是 7 |

`string` 采用写时复制（COW），两份值可以独立修改。`Vec[T]` 和 `chan[T]` 是身份句柄，复制后仍指向同一对象。给 `b` 重新赋一个新向量只会改变 `b` 的指向，不会清空 `a`。

递归类型也可以用引用连接节点。下面的 `Cons` 存一个元素和指向余下列表的引用，避免在 `List[T]` 里直接嵌入另一个 `List[T]`：

```gugu
enum List[T] {
    Nil
    Cons(T, &List[T])
}
```

## 资源与租约

文件、socket、进程这类资源句柄带显式终结：`close()` 或 `defer` 作用域清理。资源不是“用完即弃”的值；把它当普通值复制传递前，先读[内存与对象模型](../spec/memory.md)的租约规则。

```gugu
use std.fs
use std.io.{Error}
use std.path.{Path}
use std.text.{Bytes}

fn write_greeting(path: Path) Result[(), Error] {
    let options = fs.OpenOptions::new()
    options.write = true
    options.create_new = true
    let file = fs.open(path, options)?
    defer { _ = file.close() }
    _ = file.write(Bytes::from_string("hi"))?
    Ok(())
}
```

## pin：交给外部代码前的固定

把 GC 对象交给 FFI 或异步原生代码时必须 `std.mem.pin` 固定，或先拷到非移动缓冲；pin 不递归固定 referent。细则见[unsafe 与 intrinsic](../spec/unsafe.md)与[FFI 教程](ffi-unsafe.md)。

## 选择速查

| 场景 | 写法 |
| --- | --- |
| 修改副本，保留原坐标 | 按值传 `Point` |
| 改写调用者的变量 | 参数写 `&T`，调用时传 `&x` |
| 避免复制大位结构体 | 传 `&T`，注意它不是只读引用 |
| 共享同一个可变集合 | 按值传 `Vec[T]` |
| 递归结构 | `&T` 或句柄字段 |
| 外部代码可见的缓冲 | `std.mem.pin` 或非移动拷贝 |

## 用堆维护最小的三项 {#bounded-heap}

要从一串输入中保留最小的三项，可以先用前三项建一个最大堆。堆顶是当前候选中最大的值；`push_pop` 每次淘汰新值和堆顶中较大的一项，不改变堆长，也不必把所有输入存下来。

下面的 `keep_smallest` 按值接收堆句柄，仍修改调用者的堆。之前创建的迭代器则保留最初三项的快照。要让较小的优先级先出队，可以给元素套上 `Reverse`，继续使用同一个 `BinaryHeap` 类型。

```gugu
//! 用固定大小的堆筛选输入，并对比别名与快照。
use std.cmp.{Reverse}
use std.collections.{BinaryHeap}
use std.io

fn keep_smallest(heap: BinaryHeap[int], candidates: &[int]) {
    for candidate in candidates {
        _ = heap.push_pop(candidate)
    }
}

fn main() {
    let first = [8, 3, 10]
    let heap = BinaryHeap[int]::from_slice(&first)
    let original = heap.iter()
    let more = [6, 2, 2, 12]
    keep_smallest(heap, &more)
    while let Some(value) = heap.pop() {
        io.println(value)
    }

    let total = 0
    for value in original {
        total += value
    }
    io.println("旧快照合计: ", total)

    let ready = BinaryHeap[Reverse[int]]::new()
    ready.push(Reverse[int]::new(8))
    ready.push(Reverse[int]::new(3))
    if let Some(next) = ready.pop() {
        io.println("先出队: ", next.value)
    }
}
```

<!-- docs-example: output -->
```text
3
2
2
旧快照合计: 21
先出队: 3
```

保留下来的是 `2`、`2`、`3`，从最大堆弹出时是降序；`Reverse[int]` 则让最后一个队列先返回 `3`，原值仍通过 `value` 读取。

想逐项弹出结果又保留原堆时，可以先调用 `heap.clone()`，再从副本弹出。元素也必须实现 `Clone`。直接写 `let copy = heap` 不会复制堆；从 `copy` 弹出也会改变 `heap`。

## 按起始页查找相邻章节 {#chapter-neighbors}

目录只记录每章的起始页，查第 17 页属于哪一章时，不能只查键 17。把起始页和章节名存在 `BTreeMap[int, string]` 中，用 `floor_key_value` 找不大于查询页码的最大起始页：

```gugu
//! 用章节起始页查找当前章节和前后章节。
use std.collections.{BTreeMap}
use std.io

fn print_section(label: string, found: Option[(int, string)]) {
    match found {
        Some((page, title)) => io.println(label, ": ", page, " ", title),
        None => io.println(label, ": 无"),
    }
}

fn main() {
    let sections = BTreeMap[int, string]::new()
    _ = sections.insert(35, "附录")
    _ = sections.insert(1, "引言")
    _ = sections.insert(12, "安装")

    let start = 12
    print_section("不晚于 12 页", sections.floor_key_value(&start))
    print_section("不早于 12 页", sections.ceiling_key_value(&start))
    print_section("12 页之前", sections.lower_key_value(&start))
    print_section("12 页之后", sections.higher_key_value(&start))

    let middle = 17
    print_section("第 17 页所在章节", sections.floor_key_value(&middle))
    let first = 1
    print_section("第 1 页之前", sections.lower_key_value(&first))
}
```

<!-- docs-example: output -->
```text
不晚于 12 页: 12 安装
不早于 12 页: 12 安装
12 页之前: 1 引言
12 页之后: 35 附录
第 17 页所在章节: 12 安装
第 1 页之前: 无
```

`floor_key_value` 和 `ceiling_key_value` 都包含相等的情况：查 12 页，两个方法都会返回从 12 页开始的“安装”。要从那里跳到上一章或下一章，用严格的 `lower_key_value` 或 `higher_key_value`，它们不会再返回当前章节。

这些查询返回实际保存的键和值，不修改有序表。没有符合条件的起始页时返回 `None`，例如查第 1 页之前的章节。完整接口见[标准库：集合与 Hash](../spec/standard-library.md#collections-and-hash)。

## 保存引用指向的历史数值 {#snapshot-referent-values}

假设一个 `Vec[&int]` 保存指向当前库存数的引用。`iter()` 记住的是创建时每个槽里的**引用**，不是引用指向的数值。要记录某一刻的库存，就在遍历时解引用，把读到的整数存进一个独立的 `Vec[int]`。

把下面的代码放到包的 `src/main.gg`，执行 `gugu run -q --offline`：

```gugu
//! 对比引用槽的快照和按值保存的库存数。
use std.io

fn main() {
    let stock = 3
    let replacement = 7
    let live = Vec[&int]::new()
    live.push(&stock)
    let previous_slots = live.iter()

    let saved = Vec[int]::new()
    for reference in live {
        saved.push(*reference)
    }

    let editing = live
    _ = editing.set(0, &replacement)
    stock = 4

    let Some(current) = live.first() else { return }
    let Some(previous) = previous_slots.next() else { return }
    let Some(recorded) = saved.first() else { return }
    io.println("当前槽指向: ", *current)
    io.println("旧快照读取: ", *previous)
    io.println("保存的数值: ", recorded)
}
```

<!-- docs-example: output -->
```text
当前槽指向: 7
旧快照读取: 4
保存的数值: 3
```

- `editing` 与 `live` 是同一个向量的两个别名。替换第一个槽后，`live` 的第一个引用指向 `replacement`，读到 7。
- `previous_slots` 仍存着原先指向 `stock` 的引用。它不会改指向 `replacement`，但解引用时看到 `stock` 的当前值 4。
- `saved` 不存引用，而是另存当时读出的整数 3。此后替换引用槽或修改 `stock` 都不会改变这条记录。

要保留当时指向哪些对象，用迭代快照；要保留对象当时的数值，就在记录时把需要的值取出来。更多规则见[标准库：集合与 Hash](../spec/standard-library.md#collections-and-hash)。

## 用元组返回两项库存统计 {#tuple-inventory-summary}

库存变动用正数记入库、负数记出库。只遍历一次，就能得到库存净变化和入库笔数。返回类型 `(int, int)` 是一个元组：第一项是净变化，第二项是入库笔数。

把下面的代码放到包的 `src/main.gg`，执行 `gugu run -q --offline`：

```gugu
//! 在一次遍历中计算库存净变化和入库笔数。
use std.io

fn summarize(changes: &[int]) (int, int) {
    let net = 0
    let additions = 0
    for change in changes {
        net += change
        if change > 0 {
            additions += 1
        }
    }
    (net, additions)
}

fn main() {
    let changes = [3, -1, 4]
    let (net, additions) = summarize(&changes)
    io.println("净变化: ", net)
    io.println("入库笔数: ", additions)

    let shipped = [-1, -2]
    let (outbound_net, _) = summarize(&shipped)
    io.println("只出库时的净变化: ", outbound_net)
}
```

<!-- docs-example: output -->
```text
净变化: 6
入库笔数: 2
只出库时的净变化: -3
```

`let (net, additions)` 按位置给两项结果命名。如果只关心第一项，用 `_` 不绑定第二项；调用的仍是同一个函数，不必另外实现一套汇总逻辑。两项都是整数，调用方对结果的修改不会改变输入数组。

这里结果只有两项，元组比较简洁。如果要在多处传递这组统计，或者以后要加更多同类型的结果，改用具名字段的结构体，读代码时就不用记位置顺序。更多解构写法见[模式](../spec/patterns.md)。

## 让方法返回预览或更新原值 {#method-receiver-copy}

想看看画布换个宽度会是什么样，不必先改当前画布。用按值接收者 `self: Self` 生成预览；确定要修改时，再调用用引用接收者 `self: &Self` 的方法。

把下面的程序放到包的 `src/main.gg`，运行 `gugu run -q --offline`：

```gugu
//! 区分尺寸预览与更新当前画布。
use std.io

struct Canvas {
    width: int
    height: int
}

impl Canvas {
    fn with_width(self: Self, width: int) Self {
        Self { width: width, height: self.height }
    }

    fn set_width(self: &Self, width: int) {
        self.width = width
    }
}

fn main() {
    let canvas = Canvas { width: 80, height: 24 }
    let preview = canvas.with_width(120)
    io.println("创建预览后: ", canvas.width, " / ", preview.width)

    canvas.set_width(90)
    io.println("点调用后: ", canvas.width)

    Canvas::set_width(&canvas, 100)
    io.println("显式传引用后: ", canvas.width, " / ", preview.width)
}
```

<!-- docs-example: output -->
```text
创建预览后: 80 / 120
点调用后: 90
显式传引用后: 100 / 120
```

这个结构体只有整数，按值传给 `with_width` 的画布是独立副本，当前画布不会被改动。点调用 `canvas.set_width(90)` 会为引用接收者自动取得 `&canvas`。写成 `Canvas::set_width` 时，接收者改为显式的第一个实参，因此要写出 `&canvas`。两种写法都更新原画布，不影响已经得到的预览。详见[函数与闭包](../spec/functions.md)。

## 按窗口登记到访次数 {#count-arrivals-by-window}

每次到访都提供窗口编号。首次到访时登记为 1，之后在同一个编号上递增。用 `BTreeMap` 保存计数，报表就会按窗口编号排序，不用按登记顺序整理。

把下面的程序放到练习包的 `src/main.gg`，运行 `gugu run -q --offline`：

```gugu
//! 初次登记和已有计数共用一条 Entry 链。
use std.collections.{BTreeMap}
use std.io

fn register(counts: BTreeMap[int, int], window: int) int {
    counts.entry(window).and_modify(fn(previous: int) int = previous + 1).or_insert(1)
}

fn main() {
    let counts = BTreeMap[int, int]::new()
    io.println("5 号首次: ", register(counts, 5))
    _ = register(counts, 2)
    io.println("5 号再次: ", register(counts, 5))
    _ = register(counts, 5)
    _ = register(counts, 2)

    for (window, count) in counts {
        io.println(window, " 号合计: ", count)
    }
}
```

<!-- docs-example: output -->
```text
5 号首次: 1
5 号再次: 2
2 号合计: 2
5 号合计: 3
```

编号还不在表里时，`and_modify` 不调用函数，`or_insert(1)` 放入 1。已有编号时，`and_modify` 把旧计数加一并写回，`or_insert(1)` 保留更新后的值，返回它的副本。这个副本不是表中计数的引用。`register` 按值接收的是 `BTreeMap` 句柄，仍操作调用方的同一张表，所以最后能看到所有登记。Entry 的完整规则见[集合与 Hash](../spec/standard-library.md#collections-and-hash)。

## 让线路号和站点号不能传反 {#separate-route-and-stop-ids}

一条线路和一个站点都可能编号为 7，但两者不能互换。如果函数的两个参数都写成 `int`，顺序传反也能通过检查。分别用两个单字段结构体，就能让参数类型表达编号的用途。

把下面的程序放到练习包的 `src/main.gg`，运行 `gugu run -q --offline`：

```gugu
//! 数字相同，线路号和站点号仍是不同类型。
use std.io

type Number = int
struct RouteId(Number)
struct StopId(Number)

fn show_stop(route: RouteId, stop: StopId) {
    let RouteId(route_number) = route
    let StopId(stop_number) = stop
    io.println("线路 ", route_number, " / 站点 ", stop_number)
}

fn main() {
    let number: Number = 7
    let route = RouteId(number)
    let stop = StopId(number)
    show_stop(route, stop)
}
```

<!-- docs-example: output -->
```text
线路 7 / 站点 7
```

`type Number = int` 只是给 `int` 起别名；真正区分两类编号的是 `struct RouteId(Number)` 和 `struct StopId(Number)`。`RouteId(number)` 显式构造线路号，`let RouteId(route_number) = route` 则在需要显示时取出内部数字。试着把调用改成 `show_stop(stop, route)`：`gugu check --offline` 会因参数类型不匹配而失败，编译器不会因为内部数字相同就接受。规则见[类型系统](../spec/types.md)。

## 按取货顺序登记库存 {#stock-field-evaluation-order}

登记一次取货，要记住取货前的数量、实际取走的数量和取货后的余量。结构体声明可以把常用字段放在前面；构造记录时，仍可以按实际发生的顺序写出三项。

把下面的程序保存到练习包的 `src/main.gg`，运行 `gugu run -q --offline`：

```gugu
//! 从同一个库存槽记录取货前后的数值。
use std.io

struct StockChange {
    picked: int
    after: int
    before: int
}

fn pick(stock: &int, amount: int) int {
    *stock -= amount
    amount
}

fn main() {
    let stock = 7
    let change = StockChange {
        before: stock,
        picked: pick(&stock, 3),
        after: stock,
    }

    io.println("取货前: ", change.before)
    io.println("取走: ", change.picked)
    io.println("取货后: ", change.after)
    io.println("柜台余量: ", stock)
}
```

<!-- docs-example: output -->
```text
取货前: 7
取走: 3
取货后: 4
柜台余量: 4
```

构造式先读取 `before: stock`，把当时的 7 保留下来。接着 `pick(&stock, 3)` 扣减库存一次，并把返回的 3 放进 `picked`。最后，`after: stock` 读到更新后的 4。字段名决定保存到哪里，字段值表达式的书写顺序决定何时求值；`StockChange` 中的声明顺序不会把这三步重新排列。

如果读取和修改的先后不够显眼，可以先分别写出 `before`、`picked`、`after` 三个局部变量，再用 `StockChange { before, picked, after }` 组装记录。更多规则见[求值顺序](../spec/expressions.md#evaluation-order)。

## 用集合分别核对漏签与多签 {#compare-check-in-sets}

签到记录可能乱序，同一个编号也可能扫两次。用 `BTreeSet[int]` 把两份名单按成员比较，再分别判断应到的人是否都来了，以及到场的人是否全在应到名单里。人数相同不能代替这两项检查。

把下面的程序保存到练习包的 `src/main.gg`，运行 `gugu run -q --offline`：

```gugu
//! 分别核对应到人员和多出的签到人员。
use std.collections.{BTreeSet}
use std.io

fn report(label: string, planned: &BTreeSet[int], scans: &[int]) {
    let arrived = BTreeSet[int]::from_slice(scans)
    let all_present = arrived.is_superset(planned)
    let no_extra = arrived.is_subset(planned)
    io.println(label, ": ", arrived.len(), " 人，应到齐全=", all_present, "，无额外=", no_extra)
}

fn main() {
    let roster = [101, 205, 310]
    let planned = BTreeSet[int]::from_slice(&roster)
    let repeated = [310, 101, 205, 101]
    let missing = [101, 310]
    let expanded = [101, 205, 310, 412]
    let replaced = [101, 310, 412]
    report("重复扫码", &planned, &repeated)
    report("漏签", &planned, &missing)
    report("多签", &planned, &expanded)
    report("人数相同但名单不同", &planned, &replaced)
}
```

<!-- docs-example: output -->
```text
重复扫码: 3 人，应到齐全=true，无额外=true
漏签: 2 人，应到齐全=false，无额外=true
多签: 4 人，应到齐全=true，无额外=false
人数相同但名单不同: 3 人，应到齐全=false，无额外=false
```

`from_slice` 把重复编号合并成一个成员，所以第一批的四次扫码只算三人。`arrived.is_superset(planned)` 问是否漏人；`arrived.is_subset(planned)` 问是否多了名单外的人。只有两个结果都为 `true`，到场成员才刚好等于应到成员。最后一批虽然也是三人，但少了 205、多了 412，因此两个结果都为 `false`。见[集合成员关系](../spec/standard-library.md#set-membership-relations)。
