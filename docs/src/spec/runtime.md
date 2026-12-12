# 运行时与运维语义

本章规定 Gugu 程序进入、运行、诊断和退出时的可观察运行时语义。运行时与程序、调度器、并发 GC 一起参加闭世界编译；它不是可以被用户替换的第二套标准库实现。

本章中的启动顺序、状态转换、panic 边界、fatal 分类、退出类别、信号订阅和运行时控制接口是规范性契约。调度队列的具体结构、OS 工作线程数量、GC 内部页布局、系统调用号和诊断文本的空白格式不是源程序可依赖的契约。

## 运行时状态

一次进程运行只沿下列方向转换状态，不会回到已经离开的状态：

| 状态 | 进入条件 | 允许的用户行为 |
|------|----------|----------------|
| `Booting` | rt0 开始执行，尚未调用用户代码 | 只执行 runtime 初始化、启动配置解析和平台探测；不得运行用户函数 |
| `Running` | runtime 已建立普通分配、调度、GC 和 panic 边界 | `main` 与用户协程正常执行；可以使用标准库和运行时控制接口 |
| `Waiting` | `main` 已返回，仍有用户协程存活 | 现存用户协程继续运行，也可以创建后代协程；runtime 继续处理调度、GC、控制和已注册信号 |
| `Terminating` | 显式退出、主协程 panic、fatal 或自然退出收尾开始 | 不再启动用户代码；runtime 只完成允许的报告、句柄回收和进程退出 |

`Booting`、`Running` 和 `Waiting` 中的运行时控制调用是进程级的；不是 coroutine-local 状态。`Terminating` 一旦开始，任何尚未发布的用户协程结果、defer 和信号事件都不再得到语言层保证。

## rt0 与启动 {#rt0-and-startup}

每个可执行镜像都有 rt0 入口。用户代码开始前必须依次完成：

1. 固定 argv、环境和初始工作目录快照；
2. 解析所有启动配置，非法配置按本章 fatal规则结束；
3. 建立足以安全执行分配、协程、panic、信号转交和 runtime API的运行环境；
4. 把 runtime状态从 `Booting` 发布为 `Running`；
5. 调用编译器已经解析的 `main` 入口。

ELF/PE自重定位、TLS、metadata验证、heap/scheduler建立和平台 fault handler的内部次序分别由[后端](../internals/backend.md)、[GC 元数据](../internals/gc-metadata.md)和[调度器](../internals/scheduler.md)规定，不构成额外的用户启动钩子。
启动初始化仍在宿主栈上运行时，不得把尚未激活的 `main` 栈界限用于入口增长检查；只有第一次实际上下文切换到独立 `main` 栈时才发布该检查界限。启动快照解析也不得依靠托管分配或已运行的用户调度器。

原生内存预约的长度必须先按实际 OS 页大小向上舍入，再交给平台边界；预约与释放账本使用同一舍入长度。启动配置、处理器与架构控制存储也遵守这一规则，实际建立的映射与已提交页必须完整计入启动内存账本。
对齐预约裁去多余范围时，只向平台提交非空的释放区间；原始映射已满足对齐时，不得发出长度为零的前缀释放请求。

文件、计时器与信号服务可以在首次实际使用时登记。首次请求发布前必须建立对应服务与清理路径；按需登记不得丢失唤醒、取消或完成事件，也不得改变自然退出的等待和资源回收语义。没有使用这些 API 的程序不必包含其执行体。

镜像 runtime 的 `current_slot()` machine intrinsic 返回当前协程控制块句柄；x86_64 上该句柄来自固定保留的 `r14` 并通过内部返回寄存器 `rax` 交付。它不分配内存、不切换上下文，也不改变协程状态。

`gc_config()` machine intrinsic 返回编译器生成的只读 `GcImageConfig` 记录的地址。记录由 compiler 生成并随镜像一起写出，字段全部是 64 位无符号整数、按固定顺序连续排列，取值只来自已验证的 schema 与 profile：`revision`、`byte_len`、四个 schema 号、三个 profile revision、arena/block/line/granule/object-header 尺寸、TLAB span、nursery 触发量与年龄、对齐上限、card/stamp/edge 容量、每写预算、mark shard 数、pacing 预算与压力阈值。`byte_len` 由记录布局派生，runtime 在启动期用 `revision` 与 `byte_len` 校验自己读到的记录与 compiler 写出的记录一致，不一致按 `RuntimeInvariant` fatal 结束。该原语不分配内存、不切换上下文，也不改变 GC 状态。LocalHeap 的 schema 变化会同时拒绝旧的 arena side metadata；超过 block 或配置对齐上限的对象使用页粒度 LargeMapping，不回退到普通 block。

GC 控制类 machine intrinsic（`gc_config()` 及后续 GC 协调入口）只接受由 runtime 资源以 runtime 角色注入的源身份：授权依据是源单元被注入时的角色，不是模块名或路径前缀，因此普通用户源码即使写 `unsafe` 也不能调用。其余 machine intrinsic 保持既有契约（按规范路径识别）。

同一来源门禁也约束五个私有原子原语：`atomic_load_acquire[T](*T) T`、`atomic_store_release[T](*T, T)`、`atomic_fetch_or_acq_rel[T](*T, T) T`、`atomic_fetch_and_acq_rel[T](*T, T) T` 与 `atomic_compare_exchange_acq_rel[T](*T, T, T) (T, bool)`。`T` 仅允许 `byte`、`u32`、`uint`，可省略并由地址类型推导；显式类型必须与指针指向的类型一致。地址必须自然对齐、指向存活且已初始化的可访问字段，这些前置条件由 `unsafe` 调用方承担。fetch 返回该次更新线性化时的旧值，而不是新值；compare-exchange 返回读到的旧值与是否成功替换的标志，失败序固定为 Relaxed。访问严格限于 T 的宽度，不得为了修改 byte 标志而覆盖相邻字段。内存序由名字固定，调用者不能传入可变 order；这些原语不分配、不切栈，也不形成 GC 停点。

同一 runtime 注入源门禁也约束 `stack_read_word(depth)` 与 `stack_copy_raw(depth, raw, bytes, to_stack)`。depth 是从当前协程 `stack_high` 到访问起点的字节深度，raw 是非移动原生缓冲地址，to_stack 只允许 0（读栈）或 1（写栈）。调用者保证访问区间位于已初始化、仍存活的栈槽或对应输出区；原语在入口读取最新栈界后完成精确字节访问，不分配、不增长栈、不挂起，也不在访问中触发 GC。该边界用于外调按值封装和结果回写，避免普通辅助函数的入口栈增长使先前计算的裸栈地址失效，不提供用户可调用的新指针 API。

私有 `cage_control()` 无参数并返回本镜像非移动 cage 控制记录的机器字地址，遵守相同 runtime 来源门禁；它不分配、不挂起、不触发 GC。记录必须位于可写、不可执行的映射，成功解码与拒绝计数由解码机器路径更新，公开 `stats()` 通过 runtime 内部原子读取这些实际计数，不维护一份没有事件来源的副本。未启用 cage 时记录保持零计数。

`page_size(environment)` machine intrinsic 接收进程入口捕获的 envp 指针（与 `Rt0Payload.boot_environment` 同来源，调用方先清标记位），越过环境表终止零项后在 auxv 中查找 AT_PAGESZ（6），返回内核页大小字节数；auxv 缺失或不含该项时返回 0，不得回退到固定页大小。该原语不分配、不挂起、不调用 libc。当前仅 `aarch64-linux` 目标登记了机器片段实现；其他目标不绑定该 glue，引用即编译期拒绝。遵守相同 runtime 来源门禁，用户源码不可调用。

镜像是闭世界构建：compiler 发出的每一个 runtime glue 符号都必须来自登记的 runtime 定义；迁移期间尚未接管的入口只能出现在 compiler 的显式缺口清单中，并不得作为运行期能力或镜像正确性证明。未知入口在 lowering 阶段即拒绝，不能由 ELF/PE writer 解析为退出桩，也不能由用户源码提供同名替代实现。该内部门禁不扩大 `std.runtime` 的公开调用面；它只保证 compiler、镜像 runtime 与 metadata 使用同一份入口目录。
写屏障有普通和已预留两种入口。预留入口只可由 compiler 在已验证 permit 后发出，二者都必须保持 `read-old → shade → store → card-mark` 的可观察顺序和固定三参 ABI；预留入口不得在 store 之后临时扩容或停点。当前镜像已落地普通对象的 mark shade、page-cover/card 记账和 processor 固定 edge staging（512 条、满载设 overflow，不静默丢边）；owner-local consume、flush、credit 结算与 edge/candidate 消费仍属于回收阶段。

写屏障必须绑定实际改写的字段；优化删除或重排其它操作不得使普通或已预留屏障漏记旧值、新值或被改写的地址。共享字段的屏障还必须保留相应的访问租约。

Mach-O 镜像也必须在可写文件内容中保存启动 cage 容量；未启用时该字段为零。

GC coordinator 在镜像 runtime 内维护单一 cycle 状态：root snapshot、minor evacuation、major
mark/trace/sweep、barrier flush、MarkTicket/EdgeDelta consume、pacing debt 与 block return
必须按固定状态转移完成。compiler 不执行这些算法；它只生成 config、root map、trace program 和
source-role 受限的 runtime glue。`gc_alloc_slow`、`gc_refill_line`、`gc_move_one` 与 collector
入口失败时沿统一 fatal 路径报告，不能返回伪地址、跳过 forwarding 或把 raw bytes 当 root。

`main` 之前必须达到普通代码可以安全分配、启动 `async`、访问 `std.env` 和进入 panic 边界的状态。rt0 不能调用用户定义的 `static` 初始化函数、`defer` 或普通协程；这些机制在 runtime 进入 `Running` 后才有效。

启动配置解析失败属于 `InvalidConfiguration` fatal，不能以 `Panic`、`Result` 或 `main` 的错误值交给用户处理；此时 runtime 只输出报告并终止。若诊断配置本身非法，必须使用不依赖该配置的固定纯文本 emergency report。

## 启动配置与动态控制

启动配置在 `Booting` 中从进程环境读取一次。变量名按完整键精确匹配，值不参与键名比较；无关的短变量名不得导致越过字符串终止符读取。环境变量不存在时使用表中的默认值；`std.env.set` 或 `std.env.remove` 后续改变的是宿主环境快照，不会重新配置 runtime。动态 API 的设置覆盖启动值，并按调用在线性化点的先后顺序生效。
Windows 的 UTF-16 环境块和 Unix 的字节串环境表适用同一套校验。配置语法只接受表中所列的 ASCII 字符，不能截断非 ASCII 码元来匹配键或值。非法配置在 `main` 前报告 `invalid-configuration` 并以 2 退出。

| 环境变量 | 取值 | 默认值 | 作用 |
|----------|------|--------|------|
| `GUGU_RUNTIME_PROCS` | 大于 0 的十进制整数 | 启动时的可用并行度，至少为 1 | 初始并行度目标 |
| `GUGU_RUNTIME_GC_TARGET` | `off` 或十进制百分数 | `100` | 自动 GC 的堆增长目标；`100` 表示相对上次存活堆允许增长 100% |
| `GUGU_RUNTIME_MEMORY_LIMIT` | `off` 或无空白的字节量 | `off` | runtime 管理内存的软上限 |
| `GUGU_RUNTIME_STACK_MAX` | `64KiB` 至 `isize::MAX` 的字节量 | `1GiB` | 每个用户协程的逻辑栈上限；未提交整个上限的虚拟空间 |
| `GUGU_RUNTIME_TRACE` | `off`、`all` 或逗号分隔 `scheduler`、`gc`、`signal`、`panic` | `off` | 启动时打开 runtime trace |
| `GUGU_RUNTIME_DIAGNOSTICS` | `text`、`json` 或 `both` | `text` | fatal、`main` 返回 `Err` 和未处理 panic 的报告格式 |
| `GUGU_BACKTRACE` | `0`、`1` 或 `full` | `1` | 报告中包含的回溯范围 |

字节量使用十进制无符号整数，后面可以跟 `B`、`KiB`、`MiB`、`GiB` 或 `TiB`；乘法溢出、零值、未知后缀和其它拼写都是 `InvalidConfiguration`。`GUGU_RUNTIME_PROCS` 不允许 `0`。`GUGU_RUNTIME_TRACE` 的类别名只能是 `scheduler`、`gc`、`signal`、`panic`，重复项合并；`all` 等价于四类全部打开，未知类别属于 `InvalidConfiguration`。`GUGU_RUNTIME_DIAGNOSTICS` 和 `GUGU_BACKTRACE` 只能使用表中列出的值，否则同样属于 `InvalidConfiguration`。`GUGU_RUNTIME_GC_TARGET=off` 只关闭按堆增长触发的自动周期，内存上限和分配失败仍可以强制启动 GC。

`parallelism` 在执行期间可动态改变。新的并行度对随后开始的managed work生效，已在运行的coroutine不因调整立即迁移。setter 的调度切换是线性化动作，完成前必须由scheduler建立/退役相应processor、发布新的稠密active snapshot并更新processor pool；降低时不能复用旧processor ID，增加时不能按上限预分配thread。公开接口不设置固定processor硬上限，但runtime scheduler元数据必须随实际active processor保持`O(P)`，不得构造`P × P` mailbox；必要资源无法取得时进入`RuntimeInvariant` fatal，不能只更新可见数字形成部分状态。平台因容器/沙箱无法读取quota时可以回退logical processor count，但不能把宿主总核数误称为quota结果。

## 并行度与阻塞边界

`parallelism` 是同时执行 Gugu 用户代码的目标并行度，不等同于 OS线程数量，也不赋予程序可观察的处理器身份。阻塞 I/O、计时器等待、channel/锁等待和普通 `ForeignBridge` 外调会挂起当前协程；普通 bridge可以在短调用期间保留一个 runtime可随时取回的 processor lease，不能因此阻止其它 runnable协程或 GC。`ForeignBridge[DirtyCpu]` 立即释放当前 `LogicalProcessor`，但会占用受限 dirty CPU额度；`ForeignLeaf` 不释放 processor，也不会把当前协程转换为 `Foreign`。

`parallelism` 的初始值来自 `GUGU_RUNTIME_PROCS`。`std.runtime.set_parallelism(n)` 要求 `n > 0`，成功时发布新目标并返回旧值。增加目标允许 runtime 按需增加并行执行能力；降低目标不中断正在执行的协程、系统调用或外部函数。调用返回表示新目标已经发布，不表示底层 OS 线程数量已经立即收敛。超过宿主 CPU 数量的值合法，但不产生吞吐量保证。

runtime 可以使用多于 `parallelism` 的 OS 线程处理阻塞系统调用和普通 `ForeignBridge`，但统一受 `BlockingBridge` 的 `max_blocking_workers`、worker system stack、BridgeCredit 和 waiter memory cap约束，不能按调用无界创建线程。这些上限、dirty target 公式以及 poller 与 BlockingBridge 的分流是编译期 runtime 契约的一部分；改变它们会使契约指纹失效。内存压力 episode 期间，普通 blocking admission 使用 profile 登记的较低并发目标；已有调用及其 credit 保留到真实完成，不能因降额强杀线程或提前释放 payload。未取得额度的调用继续挂起，取消观察不依赖新额度发放；至少保留一个准入槽，使在途调用自然排空后，等待中的 I/O 和资源关闭仍能推进。压力解除后恢复通常目标。源程序不能观察具体的 worker 数量或 retake 的墙钟时刻。DirtyCpu 与 managed worker共享 CPU预算：`parallelism > 1` 时至少给 managed scheduler保留一个执行槽；`parallelism = 1` 时允许一个 managed worker和一个 dirty worker由 OS时间片复用。超出 dirty target 的调用在不持有 processor 的状态下排队；降低并行度不强杀已运行 work，因此 active 数量可以暂时高于新 target，且在自然排空前不接纳新 dirty call。

外部调用期间函数仍在原 OS thread或 dirty worker上执行。普通 `ForeignBridge` 若未失去原 processor lease可以直接恢复；lease已被取回或 dirty调用完成时，经 idle processor或普通 runnable调度恢复。程序不能观察两条路径的差异。普通 bridge的外部代码回调须遵守[平台与 ABI参考](platform-abi.md)的线程进入和回调边界；`ForeignBridge[DirtyCpu]` 与 `ForeignLeaf` 禁止回调。普通 bridge的 admission credit、waiting和worker cap只影响 runtime内部调度，不改变 C ABI结果。

用户协程不能把并行执行槽、工作线程编号或当前 OS 线程身份当作调度稳定性的一部分。`#[os_thread_local]` 只表示 OS 线程槽，`#[coroutine_local]` 只表示协程槽；动态并行度、阻塞等待、普通 `ForeignBridge` 和 `ForeignBridge[DirtyCpu]` 都可能改变二者的使用时机。

调度公平、抢占、`yield`、channel 和同步原语的可见性见[并发与调度](concurrency.md)。safepoint、队列、context保存与外调交接只见[调度器](../internals/scheduler.md)和[栈图](../internals/stack-maps.md)；这些机制不能改变既有 happens-before、原子内存序或资源租约规则。

## 进程寿命 {#process-lifetime}

用户协程是由 `async` 创建的协程，加上运行 `main` 的主协程。只有用户协程参与自然退出等待；runtime 的内部活动不延长程序寿命。

| 情况 | 行为 |
|------|------|
| `main` 正常返回 `()` 或 `Ok` | 主协程的 `defer` / `defer ret` 已完成；runtime 转入 `Waiting`，挂起等待所有仍存活的用户协程结束，然后自然退出 |
| `main` 返回 `Err(e)` | 打印 `e`，记录 `MainError`，仍按相同规则等待所有仍存活的用户协程，最后以程序失败类别退出 |
| `main` panic | 只展开主协程并运行它的 defer，随后立即进入 `Terminating`；其它协程不展开、不运行剩余 defer |
| `std.process.exit(code)` | 立即进入 `Terminating` 并把 code 交给宿主；不运行其它协程的剩余 defer，也不等待其它协程 |
| 所有用户协程自然结束 | 若没有未处理分离 panic，则记录 `Success`；否则记录 `UnhandledPanic`，然后退出 |

主协程正常返回后，runtime 不隐式取消用户协程，也不因为 channel、锁、`select {}` 或外部调用永久阻塞而推断死锁。需要提前结束必须由程序显式取消任务、关闭资源或调用 `std.process.exit`。
停在 `recv` 的协程仍计入存活数。调度器在没有就绪任务时可以休眠；若另一个存活协程随后发送消息，接收者应恢复，双方结束后再自然退出。

主协程尚未返回时也遵守相同规则：满 channel 的 `send`、空 channel 的 `recv` 即使没有其它就绪协程或外部等待源，也只保持等待，不触发 runtime invariant 终止。`Result[(), E]` 的入口结果必须完整交付后再决定退出类别；`Ok(())` 与 `Err(e)` 均遵守普通返回值的布局与清理规则，`Err(e)` 的错误文本按 `Print` 写入 stderr。

`Child.detach()` 或最后一个 Child lease 释放后，子进程不受 Gugu 自然退出规则强制终止；runtime supervisor 只保留必要的 OS 观察能力并回收终止记录。自然退出时仍存活的 Child 租约按 detach 处理；`Child.wait()` 取得的子进程状态不会变成父进程的退出状态，也不要求随后显式 `close()`。显式 `Child.close()` 仍按[标准库](standard-library.md)的强制终止语义执行。

自然退出必须完成仍存活的网络资源关闭，已显式关闭的 socket 不得再次关闭。Windows 的网络平台清理在 socket 关闭、未完成网络请求排空和轮询服务回收之后执行；TCP、UDP 或地址解析的成功使用不能使正常退出变为访问违例或失败。

逻辑终止类别与宿主退出状态如下：

| 逻辑类别 | 典型原因 | Gugu 约定退出码 |
|----------|----------|----------------|
| `success` | `main` 成功且所有用户协程完成 | `0` |
| `program-failure` | `main` 返回 `Err`、未处理 panic 或测试/运行器报告失败 | `1` |
| `runtime-failure` | OOM、栈溢出、runtime invariant、外部 unwind、硬件 fault 或无效启动配置 | `2` |
| `explicit-exit` | `std.process.exit(code)` | 使用调用方给出的 code |
| `signal` | 未被订阅的普通终止信号导致宿主终止 | Linux 使用宿主 signal status；Windows 使用目标平台非零 status |

跨目标代码只能依赖成功为零、失败为非零和结构化 `reason`；Linux 的 `128 + signal` 等宿主惯例不是 Windows ABI 的一部分。显式退出码的完整整数转换仍由目标的 `std.process` 规则定义。

## panic 与恢复

panic 表示程序 bug（越界、对已关闭 channel `send`、显式 `panic(...)`），不是 `Result` 表示的可预期失败。`panic` 与 `std.process.exit` 的类型是 `!`，且必须 `#[track_caller]`。

```text
#[track_caller]
fn panic(msg: string) !

#[track_caller]
fn exit(code: int) !
```

Gugu 不提供 Go 式 `recover`。恢复边界是显式的 `std.panic.catch` 或子协程的 `Join.wait()`：

```text
let r = async { dangerous() }.wait()
match r {
    Ok(v) => v
    Err(p) => log(p)
}
```

`catch` 的签名是 `fn catch[T, F: Fn() T](f: F) Result[T, Panic]`。它在当前协程、当前栈上执行 `f`；panic 展开到 `catch` 边界时，边界以内的 defer 仍运行，边界以外的 defer 不运行。不能从任意 defer 中隐式取得当前 panic。

panic 展开进入 defer 或资源清理时，必须保留该清理路径所需的活跃值；异常控制流传递的参数应在清理代码读取前完成，不能读取正常返回路径或其他前驱遗留的值。

导出为 `extern "C"` 的函数若有 panic 逃出且未被 `catch`，必须 abort 进程，禁止把 Gugu 展开继续推进外部帧。外部异常或 C++ 风格 unwind 也不得穿过 Gugu 边界。

每个子协程只有一个完成记录：正常返回保存 `Ok(T)`，panic 展开完成保存 `Err(Panic)`。在所有目标平台上，等待者被唤醒时都必须能读取本次完成的完整结果，不能观察到其他协程的返回值。任意 `Join.wait()` 都从记录产生对应的语义值；第一次成功读取 `Err` 即把 panic 标记为已处理，重复读取不重复打印，也不改变退出类别。

子协程完成 panic 展开并交回调度器后，后续协程的独立 panic 必须正常进入自己的展开路径；只有尚未结束的展开期间再次 panic 才属于 `PanicDuringUnwind`。
展开期间执行的 `defer` 再次 panic 时，不开始第二次展开；文本和 JSON 的终止报告都以 `panic-during-unwind` 分类，进程退出码为 2。

完成记录的寿命独立于协程栈。协程先完成自己的 defer，将完整返回值或 panic payload 按值传递规则发布为受追踪的完成记录，再归还旧栈；保留或复制 `Join` 只能延长该记录与结果的寿命。记录不能保留指向已归还栈的引用，重复读取仍须执行结果类型规定的语义复制。

分离协程 panic 时打印一份未处理 panic 报告并结束该协程；主协程仍运行时不因此立即终止进程。主协程已经返回、runtime 正在 `Waiting` 时，分离协程 panic 会把自然退出类别改为 `UnhandledPanic`。主协程 panic 立即终止进程。展开期间 defer 再 panic 属于 `PanicDuringUnwind` fatal。
报告完成不会延长协程寿命。最后一个用户协程结束且不再有待处理服务时，未处理的分离 panic 只影响退出类别，不能阻塞自然退出。

`Panic` 是预导入 lang item，用户不能再定义同名类型：

```text
struct Panic {
    pub message: string
    pub location: Location
}
```

`catch` 和 `Join.wait()` 的 `Err(p)` 都可以直接读取 `p.message` 及 `p.location`。后者与 `std.src.caller()` 返回同一 `std.src.Location` 类型，包含 `file`、`line` 和 `column`。捕获到的字段是原始记录的只读快照，复制出来的值可以独立使用；重复等待不会清除或改写记录。
`Panic.location` 是原始 panic 调用点，不是 `catch`、`Join.wait` 或报告点。被 `catch` 或 `Join.wait` 处理的 panic 不自动产生 runtime 报告；未处理 panic 的 JSON `location` 使用调用点源码逻辑路径及 1-based 行列，路径与消息按 JSON 字符串规则转义。编译器生成的检查失败和关闭 channel 的 send 取消使用运行时约定的字符串消息，并报告其对应表达式位置。

## fatal 与资源耗尽 {#fatal-resource-exhaustion}

fatal 是 runtime 无法安全恢复的进程级故障。fatal 不进入 `Panic`，不能被 `catch`、`Join.wait` 或用户 defer 截获；所有用户协程停止调度，runtime 尽力输出报告后终止整个进程。

| fatal 原因 | 触发条件 | 额外规则 |
|------------|----------|----------|
| `OutOfMemory` | 受限或未受限的 runtime 管理内存无法满足分配 | 先完成一次可行的 GC 重试；仍失败才终止。不得调用用户 hook 或分配普通报告对象 |
| `StackOverflow` | 用户协程需要的逻辑栈超过 `GUGU_RUNTIME_STACK_MAX` | 不展开用户栈，不运行该栈上尚未执行的 defer |
| `RuntimeInvariant` | 根表、调度器、GC 屏障或资源状态违反 runtime 内部不变量 | 这是实现故障；报告应带实现诊断，但程序不能恢复 |
| `ForeignUnwind` | 外部异常、C++ unwind 或未登记外部线程越过 Gugu 边界 | 立即停止跨边界展开，不能把外部异常映射成 `Panic` |
| `PanicDuringUnwind` | panic 展开或 fatal 报告期间再次进入不可恢复 panic | 终止路径不得递归执行用户代码 |
| `HardwareFault` | 不可安全转换的同步硬件 fault，例如非法指令或保护页之外的访问 | 只允许 best-effort 报告，然后恢复宿主默认终止行为 |
| `InvalidConfiguration` | 启动环境变量格式、范围或目标组合非法 | `main` 尚未调用，退出类别为 `runtime-failure` |

`GUGU_RUNTIME_MEMORY_LIMIT` 是软上限，不是操作系统硬隔离。它覆盖 managed heap、runtime私有 metadata、用户协程栈等 runtime管理的已提交内存，不覆盖镜像代码、操作系统内核资源或外部库自行分配的内存。runtime可以因当前对象、页粒度和并发回收周期暂时超过该值；超过 `pressure_enter_ratio` 后进入新的 pressure episode，并按 owner drain、collection、trim/decommit 的有界预算推进；episode 内的 owner drain 按 `owner_drain_items`/`owner_drain_bytes` 的单 shard 预算和 `owner_drain_interval_bytes` 的分配间隔执行，committed 快照按 `pressure_poll_bytes` 的间隔刷新。占用降到 `pressure_clear_ratio` 以下且 `pending_return_bytes`、`owner_cache_bytes`、`reclaimable_bytes` 三类都各自完成一次真实 owner drain 后才结束该 episode；平台 decommit 失败不能确认对应 drain，后续调度服务继续推进。调度器控制存储中从未使用的整页尾部可以保留 reservation 并撤销提交；再次分配前只重提交实际需要的范围，已有记录地址不变。未配置软上限时 `pressure_debt` 固定为 0，但 pending return drain 与平台分配失败仍按本节规则处理。

该口径还包括 owner-local raw/range cache、producer staging、owner inbox、forwarding chain 和尚未由 owner 消费的 `pending_return_bytes`。这些 bytes 在实际进入可复用 free structure 或完成 decommit 前都算作物理占用；pressure drain 可以先刷新消息和 cache，再执行 collection/trim。
Windows 高对齐预约的未使用 padding 属于 reserved address bytes，登记页的实际提交属于 runtime 非堆 committed bytes；这些开销不能冒充用户 payload，也不能从总量、峰值或 pressure 口径遗漏。登记页提交失败时必须释放尚未发布的完整预约，计费状态保持不变。

分配请求触发 soft limit 时，压力检测与收集执行必须分离：映射提交或释放的中间状态只能发布请求，在收集器栈和根扫描设施就绪、分配事务结束后的安全入口消费，收集期间不得递归触发压力收集。当前 pressure episode 至多启动一次 forced full cycle 决策，且只有在该 episode 真正完成一次 owner drain 之后才允许结束 episode、由下一个 episode 再取得一次 forced cycle 机会；请求的字节数与当前 committed 之和必须先超过 soft limit，仅请求本身越过 limit 时进入 drain 而不是 emergency。forced cycle 完成后若仍高于 clear 水位，runtime继续执行有界 owner drain、forwarding grace、sweep、trim/decommit和有限 assist，不在每次临界分配上重复重扫整堆。仍不能取得 headroom时进入 `OutOfMemory`；占用低于 `pressure_clear_ratio` 且 pending/cache/reclaimable 已完成 owner drain 后，才允许下一 episode 再启动 forced cycle。显式 `std.runtime.collect()` 也不保证所有内存返还宿主，不改变任何存活值或安全引用的语义，也不运行用户 finalizer。cycle 只有在全部 owner 的 root snapshot 收齐、且本地 worklist、已发布 batch、mailbox、barrier buffer、producer epoch、在途转发与未归还 credit 七项收敛条件全为 0 后才允许完成；跨 owner 的可达对象由只携带稳定身份的工作消息交给持有者标记，因此一条 cycle 不会遗漏别的 owner 的对象。mark 未收敛时本轮 cycle 不推进 credit epoch，但这不改变分配成功与否，也不使 `collect()` 失败；堆内存的回收可在后续 cycle 追平。具体 safepoint、heap和 cycle阶段见[GC内部规范](../internals/gc-metadata.md)。
allocation debt 只影响自动 collection 的节奏；memory limit 触发的 drain、emergency sweep、decommit 和 `OutOfMemory` 规则不受 `GcTarget::Off` 关闭。`GcPacingProfile` 的 `min_growth_budget`、`assist_threshold`、`assist_quantum`、`mark_cost_per_byte`、`gc_cpu_fraction`、`gc_cpu_window_cost`、`remark_cost_budget`、`evacuation_pause_bytes`、`evacuation_pause_roots`、`evacuation_pause_fields`、`pressure_enter_ratio`、`pressure_clear_ratio`、`pressure_poll_bytes`、`owner_drain_items`、`owner_drain_bytes` 和 `owner_drain_interval_bytes` 是编译期登记的实现门禁，与 `CompilerIdentity` 和 runtime tuning profile 一起版本化；它们是内部预算，不是用户可观察的时间单位。具体 debt 公式和 pressure hysteresis 见[内存所有权与消息通道](../internals/memory-messaging.md#allocation-debt-pressure-backpressure)。

分配触发的回收必须同时清扫已经不可达的存活代对象；单个 arena 或一次回收使用的工作缓冲区不是程序总堆量上限。可达数据超过一个 arena 时继续取得受统一内存账本约束的区域，原有引用、内部引用、pin 与资源生命周期保持不变。一次收集中多阶段释放的对象载荷合并计算，搬迁后仍存活的对象不算作已回收，归还内存页也不重复计算载荷。

轮询消费的压力请求只在当前已提交内存严格超过软上限时才启动收集，等于软上限不触发。

栈增长失败与栈上限的区分是：请求超过逻辑上限属于 `StackOverflow`；请求未超过上限但 runtime 页面分配失败属于 `OutOfMemory`。runtime 栈保护和 emergency report 缓冲区不得依赖当前用户栈仍然可写。

初始栈分配与增长使用同一逻辑上限，尺寸阶梯向上取整后的容量也不得超过上限。诊断 guard 不提供相邻协程之间的隔离；合法 managed code 的栈边界由函数入口检查保证，guard fault 不能变成可捕获的 panic。栈复制保留活跃帧与精确登记的栈内引用，不得把原始指针按数值猜测成需要重定位的引用。

## 诊断、回溯与报告

runtime 报告只写 stderr，不写 stdout，不调用用户格式化 trait、异步 I/O 或普通分配器。镜像内 panic 位置格式化使用固定栈缓冲区，不依赖普通值重复初始化或其 runtime 分配路径。默认 `GUGU_RUNTIME_DIAGNOSTICS=text` 输出人类可读报告；`json` 输出稳定的逐行 JSON；`both` 依次输出文本报告和 JSON 报告。报告覆盖 fatal、`main` 返回 `Err` 和未处理 panic。`main` 的 `Err(e)` 自身仍按 `Print` 规则先渲染为程序错误文本；该文本不属于 runtime report。

GC 分配器拒绝内部状态或布局不变量时，也必须先按该格式发布 `runtime-invariant` termination 报告，再以退出码 2 结束；不得仅执行静默退出。

`GUGU_BACKTRACE` 的含义：

- `0`：不输出回溯；
- `1`：输出触发故障的用户协程或主协程回溯；
- `full`：在可取得时输出所有用户协程、工作线程和 runtime 边界帧。

未处理的托管 panic 从触发帧起按调用链顺序报告当前协程的可解析帧；`1` 和 `full` 都包含这条调用链，`0` 下 JSON 的 `backtrace` 为空。此行为在 Linux、macOS 和 Windows 上相同，不依赖宿主调试符号。回溯在栈损坏、早期启动故障和硬件 fault 时是 best-effort；缺失帧用空列表表示，不把报告失败升级成新的用户 panic。文本报告的缩进和颜色不是稳定接口，但必须包含事件类别、reason、消息（存在时）、源位置（存在时）和退出类别。

JSON 报告使用 schema `gugu-runtime-report-v1`，每个事件一行，字段如下：

```text
{
    "schema": "gugu-runtime-report-v1",
    "event": "termination",
    "class": "runtime-failure",
    "reason": "out-of-memory",
    "message": "GC heap limit exceeded while allocating 4096 bytes",
    "location": null,
    "backtrace": [],
    "exit_code": 2
}
```

`event` 是 `panic` 或 `termination`；`class` 是 `success`、`program-failure`、`runtime-failure`、`explicit-exit` 或 `signal`；`reason` 是稳定的小写短名，例如 `main-error`、`unhandled-panic`、`out-of-memory`、`stack-overflow`、`runtime-invariant`、`foreign-unwind`、`panic-during-unwind`、`hardware-fault`、`invalid-configuration` 和 `signal-terminate`。`message`、`location`、`backtrace` 按事件可为空，但字段必须存在。`location` 使用 `file`、`line`、`column` 字段；`backtrace` 是按报告时可解析出的帧数组。

被 `catch` 或 `Join.wait()` 处理的 panic 没有 `event`。未处理的分离 panic 先产生 `event = "panic"`；如果它影响最终自然退出，runtime 随后产生一个 `termination` 事件。`main` 返回 `Err` 直接产生 `termination` 事件。主协程 panic 也先产生一条 `event = "panic"` 的事件，随后立即产生 `termination` 事件，其 `reason` 为 `unhandled-panic`、退出类别为 `program-failure`；展开期间再入 panic 时终止事件的 `reason` 改为 `panic-during-unwind`、退出类别为 `runtime-failure`。fatal 报告不等待其它协程、不保证用户资源租约的 defer 清理；操作系统最终回收进程资源。

本版本不提供可以替换默认报告、抑制 fatal 或改变退出类别的全局 panic hook。需要机器采集时使用 JSON 模式；需要业务级优雅退出时使用显式 signal 订阅和 `CancelToken`。

## 信号与外部终止

信号服务同步 OS 信号掩码时，操作必须作用于当前调度线程；不能把线程局部掩码变更委托给阻塞 worker。调度器栈上的信号轮询不得依赖用户协程的冷记录或挂起用户协程。

`std.signal` 是显式订阅接口。普通终止信号没有订阅者时遵循目标 OS 默认动作；runtime 不自动把 SIGINT/SIGTERM 转成根取消，也不启动隐藏的 graceful shutdown。用户可以在一个受监督协程中接收事件，再显式取消工作并等待已有用户协程。

可订阅的跨目标信号集合为：

| Gugu 信号 | Linux / macOS | Windows |
|-----------|---------------|---------|
| `Interrupt` | `SIGINT` | console Ctrl+C |
| `Terminate` | `SIGTERM` | console close、logoff 或 shutdown 的终止通知 |
| `Hangup` | `SIGHUP` | 不提供 |
| `User1` | `SIGUSR1` | 不提供 |
| `User2` | `SIGUSR2` | 不提供 |
| `Break` | 不提供 | console Ctrl+Break |

`SIGKILL`、`SIGSTOP`、非法指令、保护页 fault 和其它同步 fatal fault 不是可订阅信号。平台不提供等价事件的组合必须在编译期通过 `cfg` 排除，而不是运行时伪造另一种信号。

信号订阅的标准接口为：

```text
enum Signal {
    Interrupt,
    Terminate,
    #[cfg(any(os = "linux", os = "macos"))] Hangup,
    #[cfg(any(os = "linux", os = "macos"))] User1,
    #[cfg(any(os = "linux", os = "macos"))] User2,
    #[cfg(os = "windows")] Break,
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

默认订阅队列容量为 16。一个进程可以有多个订阅；每个订阅都收到匹配信号的独立副本。相同信号在同一订阅尚未取走时合并为一个 `SignalEvent`，`occurrences` 递增并在 `uint::MAX` 饱和；计数饱和后的额外到达也计入 `dropped()`。不同信号占用不同队列项。队列满时新信号不阻塞 OS 信号处理路径，计入 `dropped()` 并继续保留已经排队的事件。

`recv` 只挂起当前协程，`try_recv` 不阻塞；关闭且取尽队列后返回 `signal.Error::Closed`。关闭订阅不影响其它订阅；某个信号没有任何订阅者后，runtime 恢复该目标的默认处理动作。订阅的建立和关闭都在线性化点生效，信号处理器绝不直接运行 Gugu 用户代码。最后一个 `SignalSubscription` 句柄 lease 释放等价于 `close()`。在 macOS 上，若该关闭移除了某个信号的最后一个订阅，信号的原生处理动作在关闭或释放返回前恢复，不等待下一轮调度。

Linux 与 macOS 的已关闭订阅不再阻止自然退出；所有协程与资源清理结束后，信号服务归还订阅队列及控制存储，退出检查不得遗留这些映射。

信号到达时如果程序已有订阅，runtime 把事件投递给匹配订阅，不触发隐式取消、panic 或进程退出。用户可以把 `SignalEvent` 映射到 `CancelSource.cancel()`，随后按[并发与调度](concurrency.md)和[资源租约](standard-library.md)规则完成清理。没有订阅者时，普通信号的默认 OS 动作生效；runtime 在能够使用 signal-safe 输出时先尝试一条 `signal` termination 报告，再恢复默认动作。报告失败不得阻止或改变默认动作，也不能把默认终止改成等待用户协程。

signal 报告的 `reason` 使用 `signal-interrupt`、`signal-terminate`、`signal-hangup`、`signal-user1`、`signal-user2` 或 `signal-break`，分别对应可订阅的 Gugu 信号。宿主 signal status 仍按目标平台规则保留，逻辑终止类别按 `signal` 记录。

外部 FFI 或其它库直接修改 signal disposition、signal mask 或 Windows console handler 后，`std.signal` 的行为不再受 Gugu 保证；信号 API 不提供跨边界的 handler 链接或任意 signal number。

## GC、栈与运行时控制 API {#gc-stack-runtime-control-api}

`std.runtime` 公开的是 runtime 的控制与观测 facade，不公开 scheduler、collector、栈图、TLS 或 GC 元数据对象。所有 setter 都是进程级、线程安全的；多个协程并发调用时，按各自调用的线性化顺序采用最后发布的值，不为业务数据提供同步关系。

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
    pub compression_decode_rejections: uint,
    pub compression_foreign_pins: uint,
    pub compression_foreign_saves: uint,
    pub compression_foreign_copies: uint,
    pub compression_foreign_rejections: uint,
    pub range_reserved_bytes: uint,
}
```

```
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

`available_parallelism()` 是启动时探测到的正数，失败时返回 1；它不是可用 CPU 的永久承诺。`set_parallelism(0)` 返回 `InvalidValue`；在 `Terminating` 中调用任何 setter 返回 `Terminating`。新值发布后，正在运行的协程不会绑定到某个可观察执行槽，runtime只在后续调度点收敛。

`GcTarget::Automatic(p)` 的 `p` 是非负百分数：下一次自动周期的目标堆量为上一次周期结束时存活堆量加上该百分比；`Automatic(100)` 是默认行为。`GcTarget::Off` 关闭增长触发，但不关闭显式 `collect()`、内存上限触发或分配失败前的强制回收。setter 返回旧值，已经开始的 GC 周期不因设置改变而回滚。

`RUNTIME_MEMORY_LIMIT` 是runtime管理的soft limit，完整口径包括managed heap及GC metadata、stack arena reservation/commit、stack cache、hot/cold coroutine control slab、wait-node/producer staging、queue carry元数据，以及runtime可归因的native I/O buffer；不承诺限制用户自行取得的opaque foreign allocation、native库内部arena、代码/只读metadata、OS thread stack或映射镜像。runtime以同一口径进行limit判断并在内部memory accounting与trace中记录组成，不能把control slab或cache从触发条件中排除。
`pending_return_bytes`、`owner_cache_bytes` 和 `reclaimable_bytes` 分别表示尚未由 owner 消费、已提交但未被 live record 使用、以及 metadata 已确认可重用但尚未进入 free structure 的物理 bytes；这些字段是 `runtime_committed_bytes` 的互斥分类，不应在 limit 判断中重复相加。

`pending_return_bytes` 包含最后用户租约已撤销、仍等待 owner 消费关闭完成的资源控制页和目录缓冲页；请求提交、取消或 native 返回都不提前扣除。该分类在最后租约撤销、关闭完成与实际回收的 owner 状态转换中更新，采样不遍历所有资源。`owner_cache_bytes` 只计仍实际提交的空闲空间，控制区尾页 decommit 后不能继续算作缓存。压力排空必须有界推进，并保留跨轮扫描位置；同一 episode 中出现新的待归还资源、缓存或可回收表时，必须撤销对应的旧确认，重新排空后才允许按低水位退出。

`stack_limit()` 返回当前每协程逻辑栈上限。栈上限只能由 `GUGU_RUNTIME_STACK_MAX` 在启动时设置；本版本不提供降低活动栈上限的动态 setter，因为那会使已存在的栈无法满足安全返回条件。

`safepoint_poll()` 是 compiler绑定的无参数 runtime intrinsic。超限压力会发布 poll 通知；实际进入的 poll 慢路与分配、阻塞请求入口共享一次性压力 episode，启动未就绪或收集期间不得重入。fast path读取当前 `LogicalProcessor` 的 poll word；slow path可以确认 `gc_stop_epoch`、处理抢占请求、保存 stack map所需 roots、让出当前 coroutine并在恢复后重新检查 epoch。它不是阻塞 I/O API，不创建用户对象，不允许从 asm模板、`#[naked]` 或带函数体的 `#[ffi(dirty_cpu)]` 调用。注入 runtime 的队列、映射和 collector 控制事务不在编译器插入的自动 poll 处让出；通知保持 pending，由外层用户安全点、显式挂起或显式 collector 入口处理，避免在不完整账本或持锁区重入调度。该来源策略必须参与机器片段缓存身份，不能跨策略复用已编码的 poll。

`RuntimeStats` 是逐字段快照，不是业务同步原语。dirty active/waiting 从独立 dirty admission 的在途所有权与等待队列采集，不消耗或混入 blocking credit；`live_os_threads` 包含两类池尚未由 owner 确认退出的线程，以及仍持有回调登记的独立外部线程；同线程嵌套回调去重，池中 worker 不重复计数，空闲缓存栈只计入缓存字节。`gc_pause_total` 累计已完成 collector dispatcher 的单调时间差，以 Duration 保存；纳秒是表示单位，实际时钟分辨率由平台决定。协程结束只减少 `stack_live_bytes`，仍保留的栈映射继续计入 reservation 和 committed；压力服务可以随后回收这些已退出栈，且不得丢弃 Join 完成记录或仍存活的结果根。平台 decommit 失败时保留原占用并允许后续重试。排队载荷按调用者仍持有的原生缓冲宿主页计费，请求出队后不再归入 queue bytes。采样本身不得为观察建立 worker、提交 I/O、回收映射或确认尚未由 owner 消费的完成；原生已经退出但 owner 尚未归还的请求仍占用 credit。reservation、committed 与 cache 采用各自口径，缓存栈不能被计成仍存活的 OS worker，waiter metadata 小计也不能冒充包含 payload 的 queue bytes。`gc_cycles`、`gc_pause_total`、累计 message/handle/region 计数和 dropped 计数单调递增；live/committed/active/waiting 等当前量可随并发运行升降，采样后立即过时。`stack_reserved_bytes` 是 stack arena 与大栈 reservation 占用的虚拟地址总量，`stack_live_bytes` 是 live coroutine 逻辑容量之和，`stack_committed_bytes` 是 live 与 cache 共同占用的已提交宿主页；亚页共享、cache 和空页回收使三者不存在简单相等关系。`heap_live_bytes` 也不等同于可立即返还 OS 的页数。并行度刚降低时 `dirty_cpu_active` 可以暂时高于新 target；`blocking_bridge_active` 是已经取得或继承 BridgeCredit、尚未由 owner 消费完成的调用数；等待回调的外层调用与其借用执行的内层调用各占一项，但共享一个 native worker，因此 active 可以高于 worker 数。`blocking_bridge_waiting` 是 admission waiter 或已发布 bridge roots但尚未取得 credit 的调用数，`blocking_bridge_workers` 不超过 profile 的 `max_blocking_workers`，`blocking_bridge_queue_bytes` 包含 waiter metadata 与排队 payload。timer字段分别统计 active wheel/heap entries、已标记取消但未 compact 的 entries与 overflow heap/runtime slab bytes。bridge/timer 统计不提供取消 native work、强杀线程或固定调度时刻的能力。
`range_reserved_bytes` 是 provider 已预留但尚未提交的虚拟地址总量；它与 provider committed 总量互斥，同一字节不能同时计入。公开 `runtime_committed_bytes` 只报告其中非 managed heap 的提交分区，`heap_committed_bytes` 单独报告 managed heap，两者相加得到用于 limit 判断的 provider committed 总量。`pending_return_bytes`、`owner_cache_bytes`、`reclaimable_bytes` 与非 heap live record bytes 是 `runtime_committed_bytes` 的互斥分类，逐项相加恰好等于它，limit 判断不得把这些分类再次叠加。decommit 只在 allocator、scanner、forwarder 三路 lease 归零、extent 上没有 live/queued slot、没有在途 return 消息且 queue-page grace 走完后发生；平台失败的 Linux/Windows 映射必须一致。契约与门禁见[标准库](standard-library.md#platform-ranges-ledger)。

`turn_region_resets` 只统计通过 export summary 验证的整区 reset；`region_promotions` 统计经 `LocalPromote` 保留的 region。一个私有 region 只有在状态为 `Publishing`、transfer lease 为 0，且 export summary 的五位（`external-alias`、`resource-lease`、`ffi-address`、`pending-transfer`、`live-root`）全为 0 时才能 reset；任一位非零或仍有在途 transfer 时必须保留该 region 而不是释放它，因此 `turn_region_resets` 与 `region_promotions` 的划分由这组可观察条件决定，而不是由调用点选择。region 移交只在真实的 channel send/select 边界发布 `RegionTransfer` 消息；接收 owner 采纳前 region bytes 计入 `pending_return_bytes`，采纳后两侧 owner 的 committed bytes 一起移动，任何一侧都不得在此期间把它当作可复用空间。

`runtime_committed_bytes` 不包含 managed heap；limit 判断读取 runtime 管理内存的 provider committed 总量（raw extent、协程栈 arena 与 managed heap 由同一 provider 提交，已经去重），`classed_committed_bytes` 与 `stack_committed_bytes` 是它的两个互斥子集，只用于覆盖校验而不是相加。`pending_return_bytes`、`owner_cache_bytes`、`reclaimable_bytes` 和 `range_reserved_bytes` 与既有 heap/stack 统计分开报告。`remote_return_batches`、`remote_return_hops`、`forwarded_messages`、`mark_ticket_batches`、`edge_delta_batches`、`mark_credit_pending`、`shared_handle_resolves`、`shared_handle_forwards`、`turn_region_resets`、`region_promotions` 和 `compressed_ref_decodes` 分别记录 owner return、GC message、handle、region 和 cage profile 的诊断口径；`compressed_ref_decodes` 只统计 checked 解码路径上的成功次数，空压缩字不解码也不计数，被拒绝的解码计入 `compression_decode_rejections`。cage profile 的 FFI 交接另有四项计数：`compression_foreign_pins` 统计建立的 pin lease、`compression_foreign_saves` 统计通过活动 lease 完成的保存：普通和 dirty C 调用把 cage 裸地址保存到 raw 请求包前，必须验证其对象仍有活动 pin，成功保存后计一次；缺少租约时计入拒绝，释放尚未提交的请求包并进入 RuntimeInvariant。`compression_foreign_copies` 统计成功的受检复制：显式 cage profile 的 C 参数封送在读取 ABI 车道前形成按值副本，源地址位于 cage 时先验证整个复制范围，成功后累计一次；不在 cage 的普通副本不增加计数。`compression_foreign_rejections` 统计被拒绝的保存与压缩字直接交接；复制要求地址落在已知 cage 内，但它不延长地址生命周期，因此不建立 lease。`mark_credit_pending` 是本 cycle 尚未归还的 owner credit 总数，它不对应可从 committed bytes 中扣除的内存，也不构成同步、调度或回收时刻承诺。managed heap 的 32 KiB block 与 raw extent、协程栈 arena 共用同一个 provider 提交，因此已计入 provider committed 总量而不重复进入 `runtime_committed_bytes` 的账本分区；`heap_committed_bytes` 统计托管对象数据页，包括块内空闲空间以及大对象头部、对齐和页尾占用；不包含另行提交的 arena 侧元数据、GC 辅助页和 region 控制页。只有平台提交成功才增加，成功 decommit 才减少，复用已提交块不重复计费；`heap_live_bytes` 是已登记且尚未清扫的对象载荷字节，不包含对象头、对齐间隙和页尾；不可达对象在 collector 实际删除其记录前仍可被统计，forwarded 旧副本不重复计入。采样不启动一次 GC 来判定瞬时可达性，不等同于该提交分区。

`edge_delta_batches` 在一个空 staging 首次成功发布差量时增加，同批次后续条目和容量溢出不重复增加；完整 major 对对象图重新追踪后才结清该批次及其 overflow。单 managed owner 没有发生跨 owner 路由时，remote hops、forwarding 与 remote mark credit 保持零，不把本地回收伪装成远程事件。

checked pointer compression 只有在显式 cage profile 下才存在，该 profile 是编译期契约的一部分：LIR 物化表仅能用于与录制相同的压缩策略；不同策略必须重新派生该层，不得用其他层的可安装下标访问已禁用的表。默认关闭时不存在 cage，压缩引用与完整地址语义等价，世界不预留任何 cage 地址，也因此不改变 `range_reserved_bytes`。开启时 runtime 预留一个不超过 4 GiB、按 GC arena 粒度（2 MiB）对齐的 cage，managed arena 以 island 形式从 cage 切出，压缩字把 cage 内引用编码为 `cage id`（8 位）、`generation`（24 位）与 `offset`（32 位）；全零字是空引用，generation 从 1 起，编码字段总和固定 64 位。编码 offset 必须减去启动时实际取得的 cage 基址，不能截取绝对地址低位。只有实际类型布局和对齐 footprint 均落在普通块内的 LocalHeap capture cell 才能压缩；LargeMapping、SharedHeap、TurnRegion 和 pinned 车道保持完整地址或其原有 handle 表示。nursery 与 old arena 的对象及侧元数据从同一 reservation 切出、按实际提交分区计费；minor 搬迁后压缩根和压缩环境字段须重新编码，major 与写屏障在访问其指向对象前执行相同的 checked 解码。cage reservation 先计入 `range_reserved_bytes`，island 内的 extent 提交后从该项扣除并按用途进入 `heap_committed_bytes` 或 `runtime_committed_bytes`，两者仍严格互斥。解码是 checked 路径：未登记 cage、过期 generation、越界 offset 与落在 canonical hole 的地址都进入 `RuntimeInvariant`，绝不退化为按位域猜测；cage 跨越 48 位 canonical 边界时，边界以外的部分不可解码。压缩引用不能直接交给 native code，外部代码只能取得已 resolve 的完整地址，且把它保存到调用生命周期之外必须持有活动 pin lease；用租约保存与受检复制分别计入上述 FFI 统计。

`TraceConfig` 的事件写入 stderr，使用 `gugu-runtime-trace-v1` 的逐行 JSON。事件包含类别、事件名、相对 runtime 启动的单调纳秒时间和可用的协程/不透明执行槽标识；trace 只影响诊断输出，不改变调度、GC 或信号语义。trace 缓冲区满时丢弃事件并增加 `trace_events_dropped`，不能阻塞用户代码或进入用户 panic。
GC trace 的 `mark_publish`、`mark_consume`、`edge_delta_publish`、`region_promote`、`region_transfer`、`region_reset`、`handle_resolve` 和 `handle_forward` 事件与 `return_publish`、`return_consume`、`return_forward`、`block_return`、`owner_retire`、`pressure_drain`、`range_trim` 复用现有 scheduler/gc trace 开关；事件只记录稳定 descriptor/slot identity、bytes、generation、cycle、batch、credit、hop 和 duration，不记录 managed payload 地址或用户对象内容。

Dirty CPU work 不提供强制取消：`std.process.exit` 或 fatal 路径可以直接终止进程，正常自然退出是否等待仍由 `TerminationPlan.wait_foreign` 决定；等待 dirty work 的协程不会被 runtime 自动改写为成功或取消。

## 局部静态初始化

`#[coroutine_local]` 和 `#[os_thread_local]` 的初始化都允许在运行时发生，但二者不是进程启动钩子。局部槽第一次被该协程或 OS 线程读取时初始化；初始化表达式只执行一次，递归读取同一槽属于 runtime fatal，不返回半初始化值。初始化 panic 按当前协程的普通 panic 规则传播；若它发生在 runtime 无法建立 panic 边界的 `Booting` 阶段，则是 `RuntimeInvariant` fatal。

局部静态的释放顺序不构成跨协程或跨 OS 线程契约。协程自然完成时可以释放其 coroutine-local 槽；OS 线程因动态并行度、阻塞外调或进程终止而结束时可以释放其 thread-local 槽。`std.process.exit`、主协程 panic 和 fatal 不保证局部槽的用户清理。

## 实现边界

本章只规定 runtime状态、配置、公开 facade、报告和进程寿命。compiler/runtime私有共同契约分别位于 [GIR/LIR](../internals/gir-lir.md)、[栈图](../internals/stack-maps.md)、[GC 元数据](../internals/gc-metadata.md)、[调度器](../internals/scheduler.md)和[后端](../internals/backend.md)：这些文档固定 safepoint、frame、root/barrier、metadata、队列和外调交接，但不能为本章增加新的 fatal类别、清理保证、同步关系或退出行为。

## 设计参考

本章的分层边界参考以下官方资料；这些资料用于解释设计取舍，不会覆盖本章已经固定的 Gugu 语义：

- [Rust Reference：Runtime](https://doc.rust-lang.org/reference/runtime.html)
- [Rust Reference：Panic](https://doc.rust-lang.org/reference/panic.html)
- [`std::process::exit`](https://doc.rust-lang.org/std/process/fn.exit.html)
- [`std::alloc::handle_alloc_error`](https://doc.rust-lang.org/std/alloc/fn.handle_alloc_error.html)
- [Go 规范：Program initialization and execution](https://go.dev/ref/spec#Program_initialization_and_execution)
- [Go 规范：Handling panics](https://go.dev/ref/spec#Handling_panics)
- [Go `runtime` package](https://pkg.go.dev/runtime)
- [Go GC guide](https://go.dev/doc/gc-guide)
- [Go `os/signal` package](https://pkg.go.dev/os/signal)
