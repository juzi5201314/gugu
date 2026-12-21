# 概述与目标

## 一句话

Gugu 是 AOT 编译的、健全静态类型的语言：语法刻意简单，语义刻意静态。省略类型注解只影响编译期；跑起来之后不能再出现「这个字段变成了函数」这类动态对象模型。

## 设计公理

后续语法糖不得削弱这些条款。

1. **健全静态类型。** 推断可以很激进，但不是 TypeScript 那种可擦除、可 `any` 的渐进类型。
2. **静态布局。** 数据是 `struct` / `enum` / `union` / 元组 / 数组 / newtype。不是 JavaScript 对象，也不是 Lua table。
3. **闭世界。** 全程序编译结束前必须能枚举全部可达函数和类型。禁止 `eval`、禁止运行时改布局、禁止加载未知本语言代码。插件只走窄 C ABI。
4. **单态化、少装箱。** 泛型按使用处展开。擦除必须显式（`dyn Trait`、胖 `fn`）。类型身份是闭世界稠密 `TypeId`；异构容器用 `dyn Any`，不是名为 `any` 的渐进类型。
5. **分配不增加所有权语法。** 语言值语义不暴露 stack/heap选择；需要批量寿命时显式使用 arena，需要地址稳定时显式 pin。
6. **推断 ≠ 开世界。** 闭世界是代码全集可见；省略类型是编译器补全注解。
7. **运行时是语言的一部分。** 可执行镜像包含满足本规范的 Gugu runtime 与 rt0，不依赖另一个宿主 VM。
8. **性能策略不能改变语义。** 分配、屏障、换栈、safepoint 和 IR lowering 只在 [`internals/`](../internals/gir-lir.md)规定。
9. **必须有 `unsafe` 与 intrinsic。** 否则 GC、调度、channel 无法用本语言写。
10. **没有对象系统。** 禁止类、继承、原型链、隐式 `this`、运行时加字段。方法是 UFCS / `impl`，默认静态分发。
11. **闭包是一等公民。** 捕获不增加用户心智负担；捕获状态按闭包实际寿命持续有效。
12. **高并发。** 协程、抢占、channel 和多核并行不要求函数染色；具体 M:N 实现见[调度器内部规范](../internals/scheduler.md)。
13. **系统接口：** Linux 直接 syscall；Windows 薄导入地址表（IAT，Import Address Table，挂 kernel32/ntdll）。默认不链 libc。

## 目标

- 轻量：编译器短小；静态镜像；无重型宿主。
- 高性能：机器码锚点是 Rust / C++。
- 低占用：值类型、定布局、可见分配、精确可移动 GC。
- 语法简单：表面接近 Go / JS·TS / Lua。
- 使用方便：推断、短函数、插值、comptime、特化。

## 非目标

- 不用系统 `ld` / `link.exe` 作为发布模型。
- 不是渐进类型，不是字节码 VM，不是 WASM guest。
- Rust 编译器、自研后端与 Gugu runtime 等官方实现选型只见 [`internals/`](../internals/ast-hir.md)，不赋予程序 Rust ABI或新的语言语义。

## 示例

绑定与参数：`名字: 类型`。返回类型在 `()` 后，只用空白。

`main.gg`：

```gugu
use green.{bar}
use std.io.{print, println}
use std.io as io2

fn main() {
    let i = 0
    if i <= 1 {
        print(f"i = {i}")
    } else {
        io2.eprint("err")
    }
    println("i + 1 = ", inc(i), bar())
}

fn inc(i: int) int = i + 1
```

`green.gg`：

```gugu
pub fn bar() string = "bar"
```

输出：

<!-- docs-example: output -->
```text
i = 0i + 1 = 1bar
```

`use green` 只引入模块名；要打散写 `use green.{bar}`。插值必须写 `f"value={name}"`。`println` 的多参数各类型可以不同，在调用点单态化（异构参数包）。

## 源文件

UTF-8，扩展名 `.gg`。文件是模块，目录是包；规范排版见[格式化与代码风格](format-style.md)，模块和可见性见[声明与模块](declarations.md)。

## 术语 {#terminology}

`spec/` 是程序、库、工具链与外部 ABI 的唯一公开规范；`internals/` 固定官方 compiler/runtime 实现。下列公开术语在后文章节直接使用；同一概念全书只使用本表的叫法，首次出现时可在括号里附英文原文：

| 术语 | 含义 |
|------|------|
| 值 | 一次表达式求值产生的静态类型表示；按位值可复制，句柄值复制的是句柄字。 |
| 槽 | 一个可以被绑定、引用或赋值的位置；`&x` 指向的是 `x` 的槽，而不是临时值。 |
| place | 可被赋值、取引用或作为 `Index` 接收者的槽表达式，例如绑定、字段、解引用和下标。 |
| lang item | 编译器按**名字**挂钩的标准库项（类型、trait、函数）。语言语义必须解析到这些定义；用户不能再声明同名项。没有挂钩的普通 `std` 类型不是 lang item。 |
| lang trait | 作为 lang item 的 trait（如 `Print`、`Any`）。 |
| ZST / 纯 ZST | 零大小类型：`size_of` 为 0。纯 ZST 作为值没有对象身份。见 [类型](types.md)。 |
| 受管 | managed。由 GC 管理的存储与引用（受管存储、受管引用）；语义见[内存与对象模型](memory.md)。 |
| 写屏障 | write barrier。受管引用写入时通知 GC 的 IR 原语；实现策略见 [GC 元数据](../internals/gc-metadata.md)。 |
| 身份句柄 | identity handle。复制句柄字即共享同一对象的值句柄；见[值、句柄与传递](passing.md)。 |
| 资源句柄 | resource handle。持有非内存资源、按 Adaptive Resource Leasing 约定归还的值句柄；见[标准库](standard-library.md#adaptive-resource-leasing)。 |
| 协程 | coroutine。Gugu 的用户执行单元，M:N 映射到逻辑处理器；见[并发与调度](concurrency.md)。 |
| 会合 | rendezvous。无缓冲 channel 上，一次 `send` 与一次 `recv` 必须配对完成。 |
| 线性化 | 并发操作在其效果对其它操作可见的单一逻辑瞬间确定顺序。 |
| 早期 comptime | 在源码宏闭合后、单态化闭世界冻结前完成的编译期求值；可以决定类型、布局和静态语义选择。 |
| late comptime | 具体类型集合冻结后只读 type universe 的编译期求值；只能提供标量结果，不能改变类型、宏或可达性。 |
| `ParsedSource` | 只能由 `std.syntax.parse_*` 在 comptime 中产生的不透明源码片段；展开后回到主前端，不是运行时值。 |
| 源码宏展开 | 执行 `comptime source` 脚本、解析其结果并将片段插入调用点的编译阶段。 |
| 抽象分析 | 对未知运行时值传播范围、别名、内存版本、效果和控制流事实的健全全程序分析。 |
| 物理位置 | `std.src.file` / `line` / `column` 取到的调用表达式在源文件中的位置。 |
| IAT | Windows PE 的导入地址表（Import Address Table）。「薄 IAT」= 只导入 ntdll/kernel32 等少量符号，不链 CRT。 |
| 已支持目标 | 本规范当前登记并要求支持的目标：`x86_64-linux`、`x86_64-windows`、`aarch64-linux` 与 `aarch64-macos`。目标模型与 ABI 见[平台与 ABI 参考](platform-abi.md)。 |
| runtime 状态 | `Booting`、`Running`、`Waiting` 和 `Terminating`；状态转换见[运行时与运维语义](runtime.md)。 |
| fatal | runtime 无法安全恢复的进程级故障；不进入 `Panic`，不能被 `catch` 或 `Join.wait()` 截获。 |
| 终止类别 | `success`、`program-failure`、`runtime-failure`、`explicit-exit` 和 `signal`；退出码与结构化原因见[运行时与运维语义](runtime.md)。 |
| 规范格式 | `gugu fmt` 产生的确定性源码布局；`gugu fmt --check` 可以把差异作为 CI 失败。详见[格式化与代码风格](format-style.md)。 |
| registry identity | registry 索引规范化后的 HTTPS URL；它与 owner/name、精确版本共同组成 package ID。详见[发布与生态](publishing-ecosystem.md)。 |
| package checksum | 对 package 规范内容流计算的 SHA-256，不包含压缩元数据和本地路径。 |
| yanked | registry 标记为不供新解析选择、但仍可由已有锁图下载和构建的版本状态。 |
| vendor | 从有效锁图物化并带 source/checksum 映射的离线依赖树。 |

## 规范阅读与一致性规则

本书中“必须”表示实现对所有符合规范的程序都要提供的行为，“禁止”表示程序不得依赖的行为，“可以”表示实现或程序员可以选择但不能改变可观察语义的事项。若条款没有明确授予实现选择，行为按本规范固定；实现细节不能反向改变语言语义。

本书的标题锚点和章节链接来自 Markdown 正文，代码围栏里的同样写法只是示例。展示围栏本身时，外层可使用更多反引号或波浪号；外层用同一种标记单独闭合，闭栏不能比开栏短，也不能带说明。

规范把程序失败状态分为四类：

- **编译错误**：源程序无法形成合法镜像。包括词法/语法错误、名称或可见性错误、类型错误、不可驳或穷尽性错误、未初始化读取、comptime 失败、无效属性和不满足 ABI 的声明。
- **运行时 panic**：程序执行了语言定义的失败操作，例如越界、除零、无效浮点到整数转换、关闭 channel 后发送或重复关闭。panic 可以被 `Join.wait()` 或 `std.panic.catch` 收集；未收集时按[运行时与运维语义](runtime.md)处理。
- **运行时 fatal**：runtime 无法安全恢复的资源、栈、平台或内部不变量故障。fatal 不能被用户捕获，会停止整个进程，并按[运行时与运维语义](runtime.md)报告。
- **未定义行为**：程序违反 `unsafe`、原始指针、并发数据竞争、初始化、GC 或 FFI 前置条件后，规范不再约束结果。未定义行为不是可捕获的 panic，也不是 lint。

lint 是既不改变程序类型也不改变运行时语义的诊断。默认 `warn` 的 lint 不使镜像失效，只有 `deny` / `forbid` 或显式编译错误阻止产出。实现可以提供额外 lint，但未知 lint 名称和未知属性仍必须报编译错误。

## 编译输入边界

一次编译只读取已经登记的源码、清单/锁图、target/feature、build.gg结果、工具链和显式环境输入；同一输入必须得到相同语义结果。AST/HIR/GIR/LIR、query依赖、单态化与镜像写出的阶段顺序由 [`internals/`](../internals/ast-hir.md)唯一规定，前端实现不能产生本规范没有定义的新运行时行为。

受管项目在读取入口源码前，先按[包、依赖与构建模型](packages-builds.md)解析 workspace、锁图、target、feature 与 build.gg 输出；这些结果共同决定本次存在的源文件和 cfg。只有显式单文件底层编译跳过该阶段，且不能使用外部 package、workspace、feature 或 build.gg。命令行入口、参数与输出格式见[工具链与命令行](toolchain-cli.md)。

`cfg` 删除发生在名称解析之前；早期 comptime 选择发生在类型检查之内，不能让未选分支逃避类型检查；`comptime source` 先运行编译期脚本并解析生成片段，再回到 `cfg`、定义收集、名称解析和类型检查。单态化闭世界与具体类型集合冻结后才运行受限的 late comptime，且不得反向改变前述结果。所有程序可达的声明和标准库/runtime 声明必须在闭世界编译中可见，见[程序与编译模型](program-model.md)。

## 可观察行为

程序可以观察值、panic、fatal 报告、输出字节、退出码、`std.src` 源位置、channel/同步操作的结果、`std.runtime` 的运行时快照、`std.signal` 的已订阅事件以及外部 ABI 的结果。字段重排、寄存器分配、栈/堆选择、GC 移动、内联、检查消除和单态化都不是可观察语义，除非程序已经进入 `unsafe` 或 FFI 并违反了对应前置条件。实现选择的随机调度只受[并发与调度](concurrency.md)规定的公平和同步关系约束。

所有源位置均使用物理源文件、1 基行号和 1 基 Unicode 标量列号；诊断至少指出一个主源范围。源码宏展开会额外携带 `ExpansionId`、宏调用位置、宏定义位置和生成文本偏移；没有源码宏时不存在非零展开坐标。隐式宏文本替换仍不是语言机制，只有显式 `comptime source` 能生成并展开源码。

类型、名称、泛型实参及调用约束错误的主源范围必须指向产生错误的类型、路径或调用表达式；嵌套类型出错时保留内层出错节点的范围。不得用文件末尾、全文件范围或被调用声明的位置代替已知的错误使用位置；声明本身不合法时则指向对应声明中的类型或参数。

单态化、GIR lowering 与机器码生成发现的错误也必须保留当前表达式或声明的源码范围；向外传播不能覆盖已经确定的内层位置。实例化不收敛指向引入增长实例的调用，未解析的外部符号指向其使用位置。纯工具链输入或无源码对应的内部数据错误可以没有源码范围，但不能因进入后端而丢弃已有位置。

