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
