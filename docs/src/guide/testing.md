# 测试

本章用一个翻页函数演示如何验证返回值、检查预期的 panic，以及只运行某个测试。最后用两个数组操作演示如何测量性能。完整规则见[测试规范](../spec/testing.md)。

## 写测试

在包根目录新建 `tests/basic.gg`。这个文件是名为 `basic` 的独立测试目标，工具链会生成测试入口，不用自己写 `main`。如果还没有包，先按[语言入门](getting-started.md)创建一个。

```gugu-test
//! 页码从 1 开始。
use std.test

fn next_page(page: int) int {
    if page < 1 {
        panic("page must be positive")
    }
    page + 1
}

/// 翻一页。
#[test]
fn advances() {
    test.assert_eq(next_page(1), 2)
}

/// 页码 0 无效。
#[test]
#[should_panic(eq = "page must be positive")]
fn rejects_zero() {
    _ = next_page(0)
}

/// 只在显式要求时检查连续翻页。
#[test]
#[ignore]
fn advances_twice() {
    test.assert_eq(next_page(next_page(1)), 3)
}

/// 测试也可以用 Err 报告失败原因。
#[test]
fn keeps_order() Result[(), string] {
    if next_page(5) <= 5 {
        return Err("page did not advance")
    }
    Ok(())
}
```

在包根目录执行 `gugu test --test basic`。四个测试里有一个默认跳过，最后一行应为：

```text
test result: ok. 3 passed; 0 failed; 1 ignored
```

- `#[test]` 标记无参数的具名函数，返回 `()` 或 `Result[(), E]`。断言失败会触发 panic。返回 `Err(e)` 也会让测试失败，`E` 需要实现 `Print`。
- `#[should_panic]` 要求测试触发 panic。加上 `eq` 后，消息也必须完全相同。如果 `next_page(0)` 正常返回，或因别的原因触发了不同的消息，`rejects_zero` 都会失败。
- `#[ignore]` 默认跳过执行，但仍要能编译。
- `std.test` 的 `assert`、`assert_eq` 和 `assert_ne` 会报告调用位置。各测试在独立的用户协程上运行，不要依赖执行顺序。

## 选择要运行的测试

`--test basic` 选的是文件对应的测试目标；单独的 `--` 把后面的参数交给测试运行器。

例如 `gugu test advances --test basic` 会在 `basic` 里筛选所有名称包含 `advances` 的测试。要传入 `--list` 这样的运行器选项，请像下面这样写在 `--` 后面。

```text
gugu test --test basic -- --list
gugu test --test basic -- advances
gugu test --test basic -- rejects_zero
gugu test --test basic -- --include-ignored
gugu test --test basic -- --ignored
```

1. `--list` 只列出测试，包含被忽略的用例。这里能看到 `basic.advances` 和 `basic.advances_twice` 等完整名称。
2. `advances` 按名称子串筛选，匹配两个测试，其中 `advances_twice` 仍然跳过。
3. `rejects_zero` 在这个文件中只匹配一个测试，适合单独检查页码 0 的处理。
4. `--include-ignored` 连同默认忽略的用例一起执行，这次应有 4 个测试通过。
5. `--ignored` 只运行 `advances_twice`。想先检查会选中哪些测试，可以加 `--list`。

只想运行 `advances`，又不想把 `advances_twice` 算进来时，从 `--list` 复制完整名称，运行 `gugu test --test basic -- --exact basic.advances`。省略 `basic.` 会匹配不到。加上 `--list` 可只预览精确匹配，不执行测试。

要从一组用例里去掉几个，用 `gugu test -q --test basic -- advances --skip twice --list` 预览。这里会列出 `basic.advances`，排除 `basic.advances_twice`。去掉 `--list` 就能执行余下的用例。可以重复使用 `--skip`，也可以写成 `--skip=twice`。

若看到 `0 passed; 0 failed`，先用 `--list` 检查名称。没有匹配项也会成功退出。若列表为空，检查独立测试是否放在 `tests/` 下。库内测试可以写在 `src/lib.gg` 中；默认不收集 `src/main.gg` 里的测试。

## 选择包和目标

```text
gugu test                 # 按当前目录和工作区默认设置选择包
gugu test --workspace     # 整个工作区
gugu test --lib           # 只运行库中的测试
gugu test -p owner/name   # 指定包
gugu bench                # 运行基准
gugu bench -- --list      # 内建运行器只列出基准，不预热或测量
gugu bench --test basic   # 只运行 tests/basic.gg 里的基准，不运行其中的测试
```

如果在工作区根执行 `gugu test` 时少了某个包的测试，先核对[工作区默认选择](package-build.md#workspace-defaults)。`default-members` 可以只选部分包；用 `--workspace` 测试所有成员，或者用 `-p` 单独选要查的包。

用 `gugu test --help` 查看如何选包和编译目标；用 `gugu test -- --help` 或 `gugu bench -- --help` 查看内建运行器支持的筛选选项。若误写成 `--lsit`，运行器会报错而不会执行整组用例。

分隔符 `--` 之后的 `--help`、`--list` 和 `--exact` 由内建运行器处理。若目标设有[自定义测试入口](#custom-test-harness)，这些参数由它的 `main` 自行处理。

`test` 和 `bench` 只能在宿主目标上执行。包与目标的选择规则见[包、依赖与构建模型](../spec/packages-builds.md)。

## 让辅助库只用于测试 {#test-only-dependency}

如果只有测试需要一个生成预期值或样本数据的辅助库，可以用 `--dev` 添加它，不必让普通程序也依赖这个库。先在一个空目录中创建两个相邻的包：

```text
gugu new --lib expectations
gugu new --bin pager
cd pager
gugu add expectations --dev --path ../expectations
gugu update --offline
```

`expectations` 的库模板已经公开了返回 `42` 的 `answer()`。`--path` 从 `pager` 的清单目录算起，`--dev` 把依赖写进 `[test-dependencies]` 而不是 `[dependencies]`。`add` 只改清单，最后一条命令才刷新锁文件；这里两个包都在本地，不需要联网。

把本章开头的示例保存到 `pager/tests/basic.gg`，在 `use std.test` 后加一行 `use expectations`，再把 `advances` 函数内的断言改成 `test.assert_eq(next_page(41), expectations.answer())`。仍在 `pager` 目录运行：

```text
gugu check --bin pager --frozen
gugu test -q --test basic --frozen -- --exact basic.advances
```

普通 bin 检查成功；第二条命令只运行 `basic.advances`，摘要是 `1 passed; 0 failed; 0 ignored`。`--frozen` 要求沿用刚更新的锁文件并保持离线。锁文件可以记录测试依赖，但 `pager/src/main.gg` 不能因此导入 `expectations`。如果普通程序也需要它，应把它声明为普通依赖。

## 文档测试

把公开函数的用法写进 `///` 注释，就能让 `gugu test` 验证这个例子。比如在 `src/lib.gg` 里写：

```gugu-test
//! 页码工具。

/// 返回下一页的页码。
/// ```gugu
/// std.test.assert_eq(next_page(1), 2)
/// std.test.assert_eq(next_page(5), 6)
/// ```
pub fn next_page(page: int) int = page + 1
```

在包根目录执行：

```text
gugu test --lib -- --list doctest:
gugu test --lib -- doctest:
```

第一条只列出库里名称包含 `doctest:` 的用例；第二条运行它们。这里两个断言写在同一个围栏里，所以摘要是 `1 passed`。只想运行其中一段时，从当前 `--list` 输出复制完整名称，传给 `--exact`；移动注释后，名称里的行号可能变化。

`//!` 模块文档也能写同样的围栏。开栏可以不带语言名，或写 `gugu`。写 `ignore` 则只展示、不编译，因此和仍须编译的 `#[ignore]` 测试不同。文档测试失败时，报告会指向源码中的文档围栏。

## 写并运行基准 {#write-benchmark}

在包根目录添加 `benches/array_ops.gg`。文件名是 bench 目标名 `array_ops`；`#[bench]` 标记要测量的函数，内建运行器提供入口，不用写 `main`。

<!-- docs-example: bench -->
```gugu
//! 两个固定输入的数组操作。
use std.test.{Bencher, black_box}

fn sum(values: &[int]) int {
    let total = 0
    for value in values { total += value }
    total
}

#[bench]
fn sum_four(b: &Bencher) {
    let values = [1, 2, 3, 4]
    b.iter(fn() {
        let input = black_box(values)
        _ = black_box(sum(&input))
    })
}

fn prepare() [int; 4] = [1, 2, 3, 4]

fn swap_ends(input: [int; 4]) {
    let values = black_box(input)
    let first = values[0]
    values[0] = values[3]
    values[3] = first
    _ = black_box(values)
}

#[bench]
fn swap_four(b: &Bencher) {
    b.iter_batched(prepare, swap_ends)
}
```

```text
gugu bench -q --bench array_ops -- --list
gugu bench -q --bench array_ops -- --exact array_ops.sum_four
gugu bench -q --bench array_ops -- --exact array_ops.swap_four
```

第一条编译并列出 `array_ops.sum_four` 和 `array_ops.swap_four`，不会预热或计时。后两条每次只测一项：`--bench array_ops` 选择文件，`--` 后的 `--exact` 匹配运行器列出的完整函数名。去掉筛选可以测量该目标里的两项。成功测量会显示样本数、迭代数和每次迭代的中位纳秒数；不要把某次的耗时写进测试断言。

`iter` 只计回调的时间，适合反复读同一份输入。`iter_batched` 在计时外为每次迭代调用 `prepare`，只计 `swap_ends`；这样每次交换都从同一组值开始，不会沿用上次修改后的输入。每个基准只调用一次 `iter` 或 `iter_batched`。用 `black_box` 隔开输入和结果，避免这个短示例被计算成常量。对比前后版本时保持输入和编译选项一致。更多细节见[基准规范](../spec/testing.md#benchmark-harness)。

本仓库自身用 `cargo nextest run --workspace` 跑 Rust 侧回归。Rust 侧的性能基准是 `harness = false` 的 Cargo bench，需手工运行，不进默认套件，见[性能与延迟门禁](../internals/performance.md)。

## 自己编写测试入口 {#custom-test-harness}

如果一个冒烟测试要在同一个入口里完成准备和断言，可以只为该目标关闭内建运行器，不影响包里的其他测试。把下面的条目追加到包根目录的 `gugu.toml`：

```toml
[[test]]
name = "smoke"
path = "checks/main.gg"
harness = false
```

在包根目录创建 `checks/main.gg`。清单已指定路径，不需要把这个文件放进 `tests/`。

```gugu
//! 检查分页起点。
use std.io
use std.test

fn page_offset(page: int, size: int) int = (page - 1) * size

#[cfg(test)]
fn main() {
    test.assert_eq(page_offset(3, 20), 40)
    io.println("smoke: ok")
}
```

<!-- docs-example: output -->
```text
smoke: ok
```

在包根目录运行：

```text
gugu test -q --test smoke
gugu test -q --test smoke -- --list
```

两条命令都会运行 `main` 并打印 `smoke: ok`；断言失败时则以非零状态退出。这里不收集 `#[test]` 或文档测试，也没有内建运行器的摘要。第二条中的 `--list` 只是传给程序的实参；这个入口没读取它，所以不能用这条命令预览测试。需要处理实参时，见[读取命令行实参](getting-started.md#program-arguments)。

`harness = false` 只换掉入口，不会退出测试域：`#[cfg(test)]` 仍生效，也仍可使用 `[test-dependencies]`。如果只需要各自独立的测试用例，沿用默认的 `#[test]` 即可。

## 把辅助函数留在测试里 {#test-only-helper}

用 `#[cfg(test)]` 让样例数据或辅助函数只在测试构建中可用，用 `#[test]` 标记运行器真正要执行的用例。两者不必标在同一个函数上。

用 `gugu new --lib stock-count` 创建一个练习包，再把 `stock-count/src/lib.gg` 改成：

```gugu-test
//! 计算取走货品后剩余的数量。

/// 返回剩余数量。
pub fn remaining(stock: int, picked: int) int = stock - picked

#[cfg(test)]
fn sample_counts() (int, int) = (7, 3)

#[test]
fn counts_remaining_stock() {
    let (stock, picked) = sample_counts()
    std.test.assert_eq(remaining(stock, picked), 4)
}
```

在 `stock-count` 目录运行：

```text
gugu check -q --lib --offline
gugu test -q --lib --offline -- --list
gugu test -q --lib --offline
```

第一条在普通构建域检查库。此时 `remaining` 可用，`sample_counts` 和测试用例都不存在；若在普通库代码中调用 `sample_counts()`，编译器会报找不到它。

第二条只列出 `lib.counts_remaining_stock: test`。辅助函数虽然在测试域可用，但没有标记 `#[test]`，所以不单独列出或运行。第三条执行这一个测试，摘要是 `1 passed; 0 failed; 0 ignored`。用例不必标记 `pub`。完整规则见[测试构建](../spec/testing.md#test-build)。
