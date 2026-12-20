# 标准库 API

`std` 是唯一保留 package，没有 `core`/`alloc` 分层。模块清单与逐条签名见[标准库](../spec/standard-library.md)。

## 模块地图

| 模块 | 内容 |
| --- | --- |
| `std.option`/`std.result`/`std.iter`/`std.ops` | `Option`、`Result`、迭代器、运算 trait |
| `std.error`/`std.cmp`/`std.fmt`/`std.hash` | 错误模型、比较、格式化、散列 |
| `std.text` | Unicode 文本 |
| `std.collections` | `Vec`、`HashMap`、`HashSet` 等 |
| `std.io`/`std.path`/`std.fs` | `print`/`println`、路径、文件系统 |
| `std.net`/`std.process`/`std.env`/`std.time` | socket、进程、环境、时间 |
| `std.random`/`std.math` | 随机数、数学 |
| `std.sync`/`std.resource` | 锁与守卫、`Condvar`、`OnceLock`/`Lazy`、`Atomic`/`Ordering`/`fence`、取消与资源租约 |
| `std.mem`/`std.ptr` | `pin`、内存原语（`std.ptr` 仅 unsafe） |
| `std.ffi`/`std.panic` | FFI 支持、panic 拦截（`catch`） |
| `std.runtime`/`std.signal` | 运行时控制 facade、信号订阅 |
| `std.src`/`std.syntax` | comptime 源码解析 |
| `std.test`/`std.build`/`std.hint` | 断言、build 脚本接口、编译器提示 |

## Prelude

`Option`、`Result`、`Vec`、`HashMap`、`HashSet` 等在 Prelude 中免导入；其它标准库项必须显式 `use`。Prelude 是封闭兼容面，新增公开类型不会自动进入。

## 比较：一次取两个端点

用 `use std.cmp.{min, max, min_max}` 导入比较函数。`min(8, 3)` 得到 `3`，`max(8, 3)` 得到 `8`。同时需要两个结果时，`let (lo, hi) = min_max(8, 3)` 只比较一次。

如果两条记录只按优先级比较且优先级相同，`min(a, b)` 返回 `a`，`max(a, b)` 返回 `b`，`min_max(a, b)` 返回 `(a, b)`。这也适用于实现了 `Ord` 但没有实现 `Clone` 的记录。

如果记录本身没有排序规则，可以只按字段选。例如 `std.cmp.min_by_key(a, b, fn(job: &Job) int = job.priority)` 返回优先级较小的 `Job`；用 `max_by_key` 则选较大的。优先级相等时仍分别取左侧和右侧，取键函数从左到右对每项执行一次。

需要两个原值时，用 `let (lo, hi) = std.cmp.min_max_by_key(a, b, fn(job: &Job) int = job.priority)`。这样每项只取一次键、两个键只比较一次；同优先级时 `lo` 是 `a`，`hi` 是 `b`。

用 `std.cmp.Reverse[T]` 包装值可以反转比较顺序，同时用 `.value` 读取原值。若 `T` 实现了 `Clone`，`wrapped.clone()` 会调用一次载荷自己的 `clone`，返回装有克隆值的 `Reverse[T]`；直接赋值不会调用它。

## 集合：从切片构造、追加与缩短

从 `std.collections` 导入 `SmallVec`。若 `data` 是 `[2, 3, 4]`，`let values = SmallVec[int, 2]::from_slice(data[..2])` 先放入 2、3，再用 `values.extend_from_slice(data[2..])` 追加 4。超过内联容量 2 时不必手动换容器。

如果每个位置需要根据下标生成值，用 `Vec[int]::from_fn(3, fn(i: int) int = i * i)` 得到 0、1、4，不必先准备切片。也可以用 `SmallVec[int, 2]::from_fn(3, fn(i: int) int = i * i)` 得到相同的三个值，第 3 项会使它超过内联容量。生成函数只在构造时按顺序对每个下标调用一次；传入 0 不调用它。

要把已有 `Vec`、`SmallVec` 或 `Deque` 缩短到最多五项，调用 `values.truncate(5)`；一项都不留则用 `values.clear()`。两个方法都会影响同一集合的所有别名。若只想读取前五项，不改动集合，用 `values.iter().take(5)`。

需要补足长度时用 `Vec.resize`、`SmallVec.resize` 或 `Deque.resize`。例如在存有 2、3 的 `Vec[int]` 上调用 `values.resize(5, 0)`，结果是 2、3、0、0、0。再调用 `values.resize(1, 9)` 只保留开头的 2，不会用 9 覆盖它。队列从队首保留元素，在队尾补足长度。

要在中间增删元素并保留顺序，`Vec`、`SmallVec` 和 `Deque` 都支持 `insert` 和 `remove`。例如队列从队首起为 2、4、5，`values.insert(1, 3)` 返回 `true`，队列变为 2、3、4、5；接着 `values.remove(2)` 得到 `Some(4)`，队列变为 2、3、5。插入时可用 `values.len()` 指定末尾，删除时该下标越界。

要交换两个位置，用 `values.swap(0, 2)`。若 `values` 起初是 2、3、4，交换后变为 4、3、2。如果只想删除某个位置，不要求保序，可以接着调用 `values.swap_remove(0)`；得到 `Some(4)`，末项 2 补到开头，集合变为 2、3。`Vec` 和 `SmallVec` 都支持这两种操作。

队列 `Deque` 也支持 `swap`。不要求保序时，可以指定用哪一端补位。例如对 1、2、3、4、5 分别尝试 `swap_remove_front(2)` 或 `swap_remove_back(2)`，都返回 `Some(3)`。前者留下 2、1、4、5，后者留下 1、2、5、4。

要颠倒全部元素，直接调用 `values.reverse()`。例如对 2、3、4、5 操作后，读到 5、4、3、2。这个方法也适用于 `SmallVec` 和 `Deque`，不需要把结果赋回 `values`。

## 映射与集合：删除时取回原键或元素

只要原值时用 `map.remove(&query)`，还需要保存的键时用 `map.remove_entry(&query)`。例如键只按编号比较，原条目记录编号 7、名称“甲”，查询键使用编号 7、名称“乙”，返回的仍是“甲”和当前值。若值类型是 `Option[int]`，`Some((key, None))` 表示删除成功；再次删除才是 `None`。

对 `HashSet`、`SecureHashSet` 或 `BTreeSet`，用 `set.take(&query)` 取走原元素。仍以上面的编号为例，它返回的是存入的“甲”，再次查找返回 `None`。不删除时用 `get`；只关心是否删除成功时用 `remove`。

给表中的每个键收集一组值时，可以用 `groups.entry(3).or_default().push(42)`，其中 `groups` 可以是 `HashMap[int, Vec[int]]` 或 `BTreeMap[int, Vec[int]]`。第一次访问缺失的键 3 会放入一个新的空 Vec，之后取得的是同一个 Vec 句柄。已有值时不执行默认构造；普通值仍按值返回，修改返回的副本不会替换表中的槽。

## 有序集合：查看或取走两端

`BTreeMap` 按键排序，与插入顺序无关。只看下一项用 `first_key_value()`，要把它取出就用 `pop_first()`；另一端对应 `last_key_value()` 和 `pop_last()`。这四个方法在空表上都返回 `None`。

有序的 Map 和 Set 都可以通过 `Default::default()` 新建空集合，效果和各自的 `new()` 相同。可以像下面这样用左侧的类型标注选择需要的集合类型，不必给键或值提供默认值。

```gugu
//! 任务编号越小，处理顺序越靠前。
use std.collections.{BTreeMap}
use std.io.{println}

fn main() {
    let tasks: BTreeMap[int, string] = Default::default()
    _ = tasks.insert(3, "归档")
    _ = tasks.insert(1, "签收")
    _ = tasks.insert(2, "核对")
    let snapshot = tasks.iter()

    if let Some((_, job)) = tasks.first_key_value() { println("查看：", job) }
    if let Some((_, job)) = tasks.pop_first() { println("取出：", job) }
    if let Some((_, job)) = tasks.pop_last() { println("推迟：", job) }
    println("剩余：", tasks.len())
    if let Some((_, job)) = snapshot.next() { println("快照首项：", job) }
}
```

<!-- docs-example: output -->
```text
查看：签收
取出：签收
推迟：归档
剩余：1
快照首项：签收
```

处理完两端后，只剩下编号 2 的“核对”。`snapshot` 在取出任务之前创建，所以仍从“签收”开始。若不需要保存值，用 `BTreeSet`，通过 `first()`、`last()` 查看两端，通过 `pop_first()`、`pop_last()` 取出元素。

要找某个键的严格前驱或后继，用 `lower_key_value(&key)` 或 `higher_key_value(&key)`；若只保存键，则用 `BTreeSet.lower(&key)` 和 `higher(&key)`。例如键为 2、5、9 时，查询 5 得到 2 和 9，不需对键做加减。希望把等价键也算在内时，用 `floor` / `ceiling` 对应的方法。

在已建好的 `BTreeMap` 上，用 `for key in tasks.keys()` 只读键，或用 `for job in tasks.values()` 只读值。它们都按键的顺序读取创建时的快照。例如键 1 和 3 都对应“签收”时，值游标会产生两次“签收”。

若条件和已有标签都用 `HashSet[string]` 表示，`required.is_subset(&available)` 检查所需标签是否齐全，等价于 `available.is_superset(&required)`。用 `available.is_disjoint(&blocked)` 检查是否避开了所有排除项。例如已有“签收”和“核对”，要求“核对”，排除“归档”，三个判断都返回 `true`。`SecureHashSet` 和 `BTreeSet` 也支持这三个方法，比较时两侧集合类型必须相同。用非负整数编号时，也可以这样比较两个 `BitSet`。

## 迭代器：判断与查找

假设 `values` 是依次包含 2、3、4 的 `Vec[int]`。只想判断是否有匹配项时用 `any`，需要知道是哪一个时用 `find`：

| 调用 | 结果 | 空序列的结果 |
| --- | --- | --- |
| `values.iter().any(fn(n: int) bool = n > 2)` | `true` | `false` |
| `values.iter().all(fn(n: int) bool = n < 3)` | `false` | `true` |
| `values.iter().find(fn(n: int) bool = n > 2)` | `Some(3)` | `None` |

这三个例子都只检查 2 和 3，不会再读取 4。也可以在 `map` 或 `filter` 后直接调用，不必先 `collect()`。

想按下标取值用 `nth`，想知道匹配项在哪里用 `position`。仍以 2、3、4 为例，`values.iter().nth(1)` 是 `Some(3)`，`values.iter().position(fn(n: int) bool = n > 2)` 是 `Some(1)`。`values.iter().count()` 是 `3`，`values.iter().last()` 是 `Some(4)`。如果已用 `next()` 取走 2，后续查询就以 3 为第 0 项。

对 `Vec` 或 `Deque` 的快照，也可直接查还剩几项、其中某项是什么。假设 `values` 是 2、3、4，设 `it = values.iter()`，读一次 `it.next()` 后，`it.len()` 为 2，`it.get(0)` 是 `Some(3)`。再读 `it.next()` 仍会得到 3。读完后 `it.is_empty()` 为真。

要在排好序的序列中找出所有等于 4 的元素，可以对 `values` 分别调用 `partition_point(fn(n: int) bool = n < 4)` 和 `partition_point(fn(n: int) bool = n <= 4)`。例如 2、4、4、7 得到 1 和 3，下标区间是 `1..3`。如果从 `values.iter()` 取得游标并读掉 2，再查同样的边界会得到 0 和 2，下一次 `next()` 仍读到第一个 4。

如果只需要知道有没有 4 和它第一次出现的位置，先写 `let target = 4`，再调用 `values.binary_search_by(fn(n: int) int = n.cmp(&target))`。对上面的 2、4、4、7，结果是 `Ok(1)`；把目标改为 5，得到 `Err(3)`，表示可在下标 3 处插入 5。降序排列时把比较方向反过来，用 `target.cmp(&n)`。

没有自然的初始值时可以用 `reduce`。例如 `values.iter().reduce(fn(a: int, b: int) int = a * 10 + b)` 先把 2 和 3 合成 23，再和 4 合成 234，返回 `Some(234)`。空序列返回 `None`。如果希望空序列返回指定的初值，就用 `fold`。

如果回调可能失败，用 `try_fold` 或 `try_for_each`。例如 `values.iter().try_fold(0, add_checked)` 调用签名为 `fn add_checked(total: int, item: int) Result[int, string]` 的函数。假设输入为 2、3、4，第二次调用返回 `Err("超额")`，那么整个折叠返回原来的错误，不再读取 4。只关心每次访问是否成功时，用 `values.iter().try_for_each(save)`，其中 `save` 返回 `Result[(), string]`。

当筛选条件本身就是一次转换时，用 `filter_map` 可以只解析一次。下面按逗号拆分文本，跳过空字段和非整数。`find_map` 找到第一个整数就返回；它按值接收迭代器，所以后面的 `filter_map` 仍从原来位置开始。

```gugu
//! 从文本中提取能解析的十进制整数。
use std.io.{println}

fn parse(text: string) Option[int] {
    match int::parse(text.trim(), 10) { Ok(n) => Some(n), Err(_) => None }
}

fn main() {
    let fields = "x, 42 ,,-3,NaN".split(",")
    println(fields.find_map(parse))
    for n in fields.filter_map(parse) { println(n) }
}
```

<!-- docs-example: output -->
```text
Some(42)
42
-3
```

只需要某一段时，`values.iter().skip(1).take(1)` 跳过 2、只产生 3，不读取 4。要收集结果可接 `.collect()`，也可以直接用 `for` 遍历。`skip(0)` 不跳过元素，`take(0)` 连上游的第一个元素也不会读取。

要同时保留两组，用 `let (even, odd) = values.iter().partition(fn(n: int) bool = n % 2 == 0)`。例如输入 `[2, 3, 4]`，`even` 依次保存 2 和 4，`odd` 保存 3。和分别调用两次 `filter` 不同，每项只判断一次。

若要记录哪些元素真正经过了迭代管线，用 `inspect`。例如输入为 2、3、4，`values.iter().inspect(log).take(2).for_each(save)` 依次调用 `log(2)`、`save(2)`、`log(3)`、`save(3)`，不读取 4。这里 `log` 和 `save` 都接收一个整数并返回 `()`。如果只创建 `inspect` 而不读取它，`log` 一次也不会执行。

按固定间隔取值用 `step_by`。对 2、3、4，`values.iter().step_by(2)` 依次产生 2 和 4；先调用 `skip(1)` 再接 `step_by(2)` 则只产生 3。

只想跳过开头连续的偶数，可以用 `values.iter().skip_while(fn(n: int) bool = n % 2 == 0)`。对 2、3、4，它会返回 3 **和 4**，因为遇到 3 就停止判断。换成 `take_while` 则只得到开头的 2。

用 `for (i, value) in values.iter().enumerate()` 同时取序号和值。编号取决于调用位置：`values.iter().skip(1).enumerate()` 从 `(0, 3)` 开始，`values.iter().enumerate().skip(1)` 则从 `(1, 3)` 开始。

一项输入可以产生多项输出时，用 `flat_map`。如果 `rows` 是装有多行整数的 `Vec[Vec[int]]`，从 `std.collections` 导入 `VecIter` 后，`rows.iter().flat_map(fn(row: Vec[int]) VecIter[int] = row.iter())` 会按行读出整数，跳过空行。回调要返回迭代器而不是集合；读完当前行，才会对下一行调用 `iter()`。

用 `zip` 把两个迭代器一一配对。若 `names` 是 `"tea,plum,unused".split(",")`，`quantities` 是依次产生 2、3 的迭代器，`for (name, n) in names.zip(quantities)` 会得到 `("tea", 2)` 和 `("plum", 3)`。两边长度不同时，以较短的一边为准。

如果要先看一个字符再决定是否取走，用 `let it = "-42".chars().peekable()`。`it.next_if(fn(c: char) bool = c == '-')` 取走负号，`it.peek()` 和随后一次 `it.next()` 都返回 `Some('4')`。换成 `"42"` 时，检查负号得到 `None`，第一个数字仍留在游标上。

自定义迭代器可能在一次 `None` 后再次产生值。如果第一次没有值就算结束，先调用 `source.fuse()`。即使随后反复调用 `next()`，也不会再读取原来的数据源。

## Option 和 Result：选用备选值

检查可选设置时，如果缺省也有效，用 `limit.is_none_or(fn(n: int) bool = n > 0)`。`None` 直接通过，不调用谓词；`Some(8)` 也通过，`Some(0)` 不通过。如果必须提供设置且满足条件，改用 `is_some_and`。

要在缓存没命中时再查询后备数据，用 `or_else`。`or` 适合备选值已经在手的情况，写成 `or(backup())` 时，即使命中缓存，也会先调用 `backup()`。

```gugu
//! 比较缓存命中时两种回退方式的读取次数。
use std.io.{println}

fn main() {
    let reads = 0
    let backup = fn() Option[int] {
        reads += 1
        Some(42)
    }
    let hit = Some(7)
    let miss: Option[int] = None
    println(hit.or_else(backup), ":", reads)
    println(miss.or_else(backup), ":", reads)
    println(hit.or(backup()), ":", reads)
}
```

<!-- docs-example: output -->
```text
Some(7):0
Some(42):1
Some(7):2
```

如果不需要保留 `Option`，可用 `miss.unwrap_or(7)` 直接拿到整数 7。`Result` 也支持这两类操作；区别是 `or_else` 的回调接收原错误，可以改用另一种错误类型，而 `unwrap_or_else` 的回调直接返回成功值。

若希望缺值时使用成功类型本身的默认值，调用 `unwrap_or_default()`。上例中 `hit.unwrap_or_default()` 是 7，`miss.unwrap_or_default()` 是 0。对 `Result[T, E]` 只要求 `T: Default`，不要求错误类型 `E` 提供默认值。

需要两项都存在才继续时，用 `left.zip(right)`。例如两个可选坐标分别是 `Some(3)`、`Some(4)`，配对得到 `Some((3, 4))`；任一坐标缺失则得到 `None`。这时再调用 `unzip()` 只会得到 `(None, None)`，不能恢复另一项。

想记录失败原因又要继续传递结果时，用 `return result.inspect_err(log)`。如果 `result` 是 `Err("超时")`，它会先调用一次 `log("超时")`，再返回同一个错误。要观察成功值则用 `inspect`，它也适用于 `Option`。与迭代器的惰性 `inspect` 不同，容器的回调在方法返回前执行。

## 字符串：字节、字符与切片

`string` 用 UTF-8 存储文本，不能用 `s[i]` 取单个字符。以 `let s = "A茶🍵"` 为例，`A` 占 1 个字节，`茶` 占 3 个，`🍵` 占 4 个。下标从 0 开始：

| 操作 | 写法 | 结果 |
| --- | --- | --- |
| 取字节数 | `s.len()` | `8` |
| 判断是否全为 ASCII | `s.is_ascii()`、`s.bytes_view().slice(0..1).is_ascii()` | `false`、`true` |
| 读第一个字节 | `s.byte_at(0)` | `Some(65)` |
| 遍历原始字节 | `for b in s.bytes_view() { … }` | 按 UTF-8 编码依次得到 8 个 `byte` |
| 读第二个 Unicode 标量 | `s.char_at(1)` | `Some('茶')` |
| 读第三个 Unicode 标量 | `s.char_at(2)` | `Some('🍵')` |
| 读不存在的第四个标量 | `s.char_at(3)` | `None` |
| 遍历标量和字节位置 | `s.char_indices()` | 依次产生 `(0, 'A')`、`(1, '茶')`、`(4, '🍵')` |
| 从末尾读取标量和位置 | `s.char_indices().next_back()` | `Some((4, '🍵'))`；与 `next()` 共用未读区间 |
| 移除副本的末尾标量 | `let copy = s; copy.pop()` | 返回 `Some('🍵')`，`copy` 变为 `"A茶"`，`s` 不变 |
| 按标量编号（不是字节位置） | `s.chars().enumerate()` | 依次产生 `(0, 'A')`、`(1, '茶')`、`(2, '🍵')` |
| 判断偏移能否用来切片 | `s.is_char_boundary(2)` | `false`（落在“茶”中间） |
| 截取完整的标量 | `s.checked_slice(1..4)` | `Some("茶")` |
| 只截取“茶”的后两个字节 | `s.checked_slice(2..4)` | `None`；改用 `s.bytes_view().checked_slice(2..4)` 可得到这两个原始字节 |
| 查找首个匹配的字节偏移 | `s.find("🍵")` | `Some(4)` |
| 查找最右匹配，允许重叠 | `"ababa".rfind("aba")` | `Some(2)` |
| 判断是否包含子串 | `s.contains("茶🍵")` | `true` |
| 查找不存在的子串 | `s.find("🍵茶")` | `None` |
| 在首个分隔符处拆开 | `s.split_once("茶")` | `Some(("A", "🍵"))` |
| 保留后面的分隔符 | `"key=a=b".split_once("=")` | `Some(("key", "a=b"))` |
| 按最后一个点拆出扩展名 | `"book.zh.md".rsplit_once(".")` | `Some(("book.zh", "md"))` |
| 按每个分隔符拆分 | `"A::B::::".split("::")` | 依次产生 `"A"`、`"B"`、`""`、`""` |
| 从左拆成至多两段 | `"key=a=b".splitn(2, "=")` | 依次产生 `"key"`、`"a=b"` |
| 从右拆成至多两段 | `"key=a=b".rsplitn(2, "=")` | 依次产生 `"b"`、`"key=a"` |
| 从右选取不重叠的分隔符 | `"ababa".rsplit("aba")` | 依次产生 `""`、`"ab"` |
| 替换所有不重叠的匹配 | `"ababa".replace("aba", "X")` | `"Xba"`，原串不变 |
| 重复整个字符串 | `"茶🍵".repeat(2)` | `"茶🍵茶🍵"`，14 个 UTF-8 字节 |
| 用分隔符连接字符串 | `let fields = ["甲", "", "乙"]; std.text.join(&fields, "/")` | `"甲//乙"`，保留空字段 |
| 只读前两个字段 | `"茶,水,果".split(",").take(2)` | 依次产生 `"茶"`、`"水"`，无需收集后续字段 |
| 按空白拆分，保留标点 | `" 茶,\t　🍵 ".split_whitespace()` | 依次产生 `"茶,"` 和 `"🍵"`，中间没有空字段 |
| 检查前缀和后缀 | `s.starts_with("A茶") && s.ends_with("🍵")` | `true` |
| 去掉匹配的前缀 | `s.strip_prefix("A")` | `Some("茶🍵")` |
| 去掉匹配的后缀 | `s.strip_suffix("🍵")` | `Some("A茶")` |
| 去掉原始字节前缀 | `s.bytes_view().strip_prefix("A".bytes_view())` | `Some("茶🍵".bytes_view())` |
| 后缀不匹配 | `s.strip_suffix("茶")` | `None` |
| 按字节范围取中间的字 | `s[1..4]` | `"茶"` |
| 从字节偏移 4 取到末尾 | `s[4..]` | `"🍵"` |

需要确认程序实际使用的 Unicode 版本时，从 `std.text` 导入 `unicode_version`，取 `let v = unicode_version()`，再读 `v.major`、`v.minor` 和 `v.patch`。当前会得到 `17.0.0`。`gugu version` 中的 `unicode: 18.0.0` 描述的是编译器，不是这段程序使用的表。

去掉两端的空白用 `"　茶 🍵\n".trim()`，结果为 `"茶 🍵"`。只去掉一端用 `trim_start()` 或 `trim_end()`。数值解析不会自动忽略空白，读取带换行的输入时可用 `int::parse(line.trim(), 10)`。

想保留全角空格时，用 `" 　茶\r\n".trim_ascii()`，结果为 `"　茶"`。`trim_ascii_start()` 和 `trim_ascii_end()` 只去掉一端的 ASCII 空白。这三个方法也能直接用于 `Bytes`，不要求内容是合法的 UTF-8。

`byte_at` 和 `char_at` 对非负越界下标返回 `None`，负下标会触发 panic。切片的起止位置都是**字节偏移**，不包含终点，且必须落在 UTF-8 字符边界上。`s[1..2]` 会截断 `茶`，因此会触发 panic。

逐个处理 Unicode 标量用 `s.chars()`；按用户看到的字符分组用 `s.graphemes()`。例如，`let accent = "e\u{301}"` 由字母 `e` 和组合重音符组成，占 3 个字节。`accent.chars()` 迭代两次，`accent.graphemes()` 只迭代一次。

字符串按 UTF-8 字节比较，所以 `accent == "é"` 为 `false`。要比较规范等价的文本，先用 `use std.text.{NormalizationForm}` 导入规范化形式，再把两边统一成同一种形式。这里 `accent.normalize(NormalizationForm::NFC) == "é"` 为 `true`。详见[字符串规范](../spec/standard-library.md#mutable-cow-string)。

## 时长：总量与秒内余量

`let d = Duration::new(1, 1234567890)` 表示 2 秒加 234567890 纳秒。`d.as_millis()` 为 2234，`d.subsec_millis()` 为 234；`d.as_micros()` 为 2234567，`d.subsec_micros()` 为 234567。用 `Duration::from_micros(250)` 构造 250 微秒。

显示或估算秒数时，用 `Duration::from_millis(1500).as_secs_f64()` 可得到 `1.5`，而 `as_secs()` 只返回完整的 `1` 秒。需要单精度时用 `as_secs_f32()`。浮点结果可能舍入，精确计算仍使用整数总量。

把总量存为 `u128` 后，直接用 `Duration::checked_from_nanos(d.as_nanos())` 就能得到 `Some(d)`，无需转成较小的 `uint`。相应地，`Duration::checked_from_micros(d.as_micros())` 得到 `Some(Duration::new(2, 234567000))`，`Duration::checked_from_millis(d.as_millis())` 得到 `Some(Duration::from_millis(2234))`。超出时长范围时三个入口都返回 `None`。

比较时长可以直接写 `d > Duration::from_secs(2)`。需要知道结果能否表示时，用 `d.checked_add(other)` 或 `d.checked_sub(other)`，例如 `Duration::from_secs(1).checked_sub(d)` 返回 `None`。

只关心两个时长相差多少时，用 `a.abs_diff(b)`，无需先比较大小。`Duration::from_millis(1500).abs_diff(Duration::from_secs(2))` 返回 500 毫秒；交换两个输入结果相同，相等时返回零。

按倍数调整时长可用 `checked_mul` 和 `checked_div`。例如把 1 秒分成 4 份，`Duration::from_secs(1).checked_div(4)` 得到 `Some(Duration::from_millis(250))`。乘法溢出或除数为零时得到 `None`。

扣除已用时间，剩余时间最少为零：`Duration::from_secs(1).saturating_sub(d)` 直接得到零时长。用 `delay.saturating_mul(2)` 加倍退避时长，或用 `delay.saturating_add(extra)` 延长等待时间，溢出时都得到最大时长。若需要区分刚好到达上限和溢出，仍用 `checked_*`。

比较两次保存的 `Instant` 时，`end - start` 会把逆序和相等都算作零。需要发现顺序颠倒时，用 `end.checked_duration_since(start)`：若 `end` 更早，得到 `None`；若两者相等，得到 `Some(Duration::from_nanos(0))`。

## 常用条目

```text
std.io.print / println / eprint / eprintln
std.test.assert / assert_eq / assert_ne
std.sync.Mutex / MutexGuard / RwLock / RwReadGuard / RwWriteGuard / Condvar
std.sync.Atomic / Ordering / fence
std.sync.CancelSource / CancelToken / OnceLock / Lazy
std.fmt.Formatter            // new / finish / write_str / write_char / pad / pad_integral
std.fmt.Formatter            // debug_struct / debug_tuple / debug_list / debug_set / debug_map
std.runtime.set_parallelism(n)
std.mem.pin
std.panic.catch
std.fs.open -> Result[File, std.fs.Error]
```

锁与守卫、一次性初始化和原子操作的完整签名及内存序约束见[并发与调度](../spec/concurrency.md)。`Mutex.lock()`、`RwLock.read()`、`RwLock.write()` 分别返回对应守卫；读守卫用 `snapshot()` 取语义副本，写守卫用 `get()` 取得可写引用。条件变量接收 `&MutexGuard[T]`，典型用法是在条件循环中调用 `cond.wait(&guard)`，返回后继续通过原守卫读取受保护值。

`print` / `println` 按参数顺序连接 `Print` 文本，不插入分隔符，写 stdout；`eprint` / `eprintln` 写 stderr。两个 `*println` 版本追加换行，包括空参数调用。短写继续写剩余字节；错误或零写入时静默停止。

上述 `Formatter` 方法及结构化 `debug_*` builder 已提供运行时实现。builder 以 `field` / `entry` 链式追加 Debug 值，`finish` 幂等；`{:#?}` 递归使用四空格缩进与尾逗号。准确签名见标准库规范。当前运行时支持 string、char、bool 和全部整数类型的适用格式，以及 f32 / f64 的 `Print`、`Debug`、`LowerExp`、`UpperExp`，包括 precision、width、fill、alignment 与负零。

错误模型（领域错误 vs panic）、可变 COW `string`、`Bytes`/`ByteBuffer` 与集合的完整契约见[标准库](../spec/standard-library.md)各节。

数值运算使用 `value.checked_add(other)` 等整数固有方法，以及 `std.math.sqrt(value)`、`value.sqrt()` 等浮点入口。`std.math` 的浮点自由函数采用 `f64`，`f32` 固有方法保持 `f32`；`abs` 接受任意机器数值类型。整数进制转换使用 `T::parse(text, radix)` 和 `value.format_radix(radix)`，浮点解析使用 `f32::parse(text)` 或 `f64::parse(text)`。

计算两个整数之间的距离时用 `a.abs_diff(b)`。例如 `i8(-128).abs_diff(127)` 得到 `u8(255)`。不要先算 `a - b` 再取绝对值，这个例子的差会先在 `i8` 中环绕。

要把容量向上取整到二次幂，可用 `uint(33).checked_next_power_of_two()`，结果为 `Some(64)`。已有的二次幂会原样保留；位宽不足则返回 `None`。只需判断时用 `uint(64).is_power_of_two()`。

数学内核随工具链分发。来源为 [SLEEF 3.9.0](https://github.com/shibatch/sleef/tree/3.9.0)（Boost Software License 1.0）及 [CORE-MATH](https://github.com/inkydragon/core-math) `85430b3e`（MIT；与 `core-math-sys` 1.4.0 的发布源码一致）；移植源码保留原作者和许可全文。
