# 程序与编译模型

## 编译形态

Gugu 官方工具链把程序 AOT 编译成本地镜像；字节码 VM、运行时 `eval` 和开世界代码加载不属于本规范。实验性 JIT 只能作为同一闭世界程序的执行实现，不能扩大程序可见的函数、类型或 ABI；具体 compiler/runtime实现语言和 IR/后端结构见 [`internals/`](../internals/ast-hir.md)。

```text
gugu check main.gg
gugu build main.gg
```

`check` 与 `build` 的完整命令行契约见[工具链与命令行](toolchain-cli.md)。

## 闭世界与全程序编译

一次产生可执行文件或 C 导出库的编译必须看见全部可达的 Gugu 代码：所选 target、其解析后的 package 依赖图、标准库和用 Gugu 写的 runtime。项目工具按 `gugu.toml` 与 `gugu.lock` 选择 target 入口，底层编译器从该入口开始闭世界可达性，见[包、依赖与构建模型](packages-builds.md)与[声明与模块](declarations.md)。命令行入口与参数见[工具链与命令行](toolchain-cli.md)。

依赖的公开条目来自锁定 package 的 lib target；path、Git、registry 与 vendor 输入遵循同一名称与类型检查规则。`use dep_alias` 指向该依赖的 lib 入口，`use dep_alias.module` 指向其源码根下的模块。每个 package 只能通过自己的直接依赖别名访问外部 package；依赖的公开再导出可被消费者使用，私有条目与未声明的传递依赖别名不可见。相同 package 的别名不改变定义身份，不同 package 中的同名模块与类型保持独立。

宿主文件系统对同一 package 的不同物理路径表示不得改变源码的 package 相对逻辑路径，也不得改变依赖解析结果。

同一源码表中，每个逻辑路径只能对应一个文件。若内建源码之间或内建源码与已有源码之间出现重名，拒绝本次装入；原有输入、文件编号和诊断位置必须保持可用。

依赖源码按其锁图所属的 normal、test 或 build 域启用 feature。example、test 与 bench 消费测试图，build task 消费宿主 build 图；依赖自身仅传播 normal 依赖，消费者的 `cfg(test)`、`cfg(bench)` 和自定义 cfg 不传入依赖。依赖内部的 `embed_file` 只能读取该 package 已验证输入中的文件。依赖源码、启用 feature、直接别名映射与嵌入文件内容都参与本次编译身份；依赖变化不得复用旧的 build task 执行结果。

因此，程序可观察模型满足：

- 执行开始前，可达的 Gugu 函数、具体类型、impl、vtable、闭包和导出集合已经封闭；
- 每个拥有 `TypeId` 的具体类型在该镜像中有唯一稠密编号，运行时不能追加类型；
- 运行期间不能引入新的 Gugu 函数、类型布局或 impl 选择；
- 运行期间不存在 `eval`、字符串转代码或对任意值执行动态函数调用；编译期间的显式 `comptime source` 只能在闭世界中生成并重新解析源码，不能把动态代码加载能力带入运行时。
- 跨语言执行只通过规范规定的 C ABI、系统调用和平台入口。

可达性收集、单态化、源码宏展开、抽象分析、布局、栈图与管理动作的内部顺序见[单态化与编译缓存](../internals/monomorphization-cache.md)、[comptime 与抽象分析](../internals/comptime-analysis.md)、[GIR/LIR](../internals/gir-lir.md)和[GC 元数据](../internals/gc-metadata.md)，不在本章重复定义。

编译器可以复用同一分析输入的不可变索引和已验证中间结果，或合并重复的内部计算；
这些优化不得改变程序可观察行为、诊断、类型与布局身份，或让尚未证明安全的运行时检查被省略。
测试构建也遵守同一语义，不得用跳过生产阶段必需的校验来代替等价的编译优化。
复用 CFG 邻接索引或有序放置记录时，也必须保留原边顺序、重复边及相同键的首次命中语义，不能因为优化内部查询而改变控制流、值存储或资源动作。
常量传播可在 CFG 不变的固定点内复用入边索引；所有可达前驱必须参与合并，未知输入或不一致常量不能被省略。
重建常量与寄存器/溢出槽重排必须保留并行传递的全部旧值：只有旧位置之间的搬运结束后才能覆盖常量的最终目标，不能让临时寄存器复用改变字符编码、算术结果或分支的默认值。
优化内部查找或复用参数上下文不得改变类型参数的词法作用域与捕获归属，也不得改变可达闭包、目标 ABI 或既有镜像的符号身份。
共享已编码或已解码的内建制品不得改变编译输入身份。已验证的不可变内建基底可以按目标、artifact 物化表实际内容身份与层 revision 复用；缓存命中仍须匹配这些身份，不能只信任制品声明的摘要。用户定义只追加到当前会话数据，内建编号前缀保持不变。`Span`、`SourceTableId`、诊断位置及其他依赖当前源码表的绑定信息必须按本次会话重建。容器长度、摘要、目标与物化表校验仍须在首次安装前完成，损坏或目标不匹配的制品不能因共享缓存被接受。

首次加载可直接从已完整解码并通过结构校验的规范字节计算 IR 指纹；结果必须与现算 IR 的规范编码指纹一致。省去重复编码不得省去截断、尾随字节、非法判别值、映射顺序或 IR 结构校验，也不得改变冷、热会话的输出身份。

用于验证 runtime ABI 或布局的契约记录不等于可执行函数；完整记录验证不能以生成该记录入口的机器代码为前提。runtime 执行体只由真实调用、启动与已登记机器入口需求进入闭世界，普通用户的入口、导出和 `#[used]` 根语义不变。

优化证明分支不可执行后，可移除只由该分支引用的函数执行体。最终执行集合必须闭合于直接调用、函数取址、闭包、vtable、导出适配器及机器入口的隐含引用；对应的函数元数据随执行体裁剪，已冻结的类型身份与编号不重新分配。size 档可以共享等价的纯计算返回块及未取址的纯叶函数，但必须保留入口、导出、`#[used]`、运行时入口与可观察函数身份。

工具链可以预编译超出当前程序需求的标准库和运行时函数以供复用，但预编译目录本身不构成最终程序的可达根。构建期录制与用户编译的根策略须区分缓存身份，最终镜像仍须满足当前程序的执行闭包。
各目标的预编译分析、LIR 与机器片段必须和相同目标、优化档位下的现算结果等价。安装须保留调用、常量、类型与元数据引用的当前程序绑定；构建期的类型编号或常量池偏移不得作为另一程序的既定编号复用。目标、编码版本或派生规则不匹配的制品必须被拒绝，不能跳过校验后继续安装。

寄存器与栈槽可以在互不重叠的活跃区段复用。任何位置切换必须在实际执行路径上完成；GC、栈复制、调用、异常与控制流会合点仍须看到完整且可更新的活跃值，不能复用暂停前的过期指针。上下文保存点被多次恢复时，每次恢复都必须保留跨保存点的值；首次恢复之后的临时变量不能覆盖后续恢复仍需读取的存储。

活跃性必须沿控制流边传播，包括没有机器指令的中间块与循环回边；块的布局顺序不改变值的使用和定义关系。同一机器指令先读取输入，再定义输出；首次定义前的读取仍依赖前驱中的值。优化活跃性计算不得扩大可复用存储的范围、丢失分支间的活跃空洞，或改变已有调用与安全点约束。

## 支持目标

本版本钉死必须支持的两个目标；目标名、目标键、数据模型和平台 ABI 的完整登记见[平台与 ABI 参考](platform-abi.md)：

| 目标名 | 备注 |
|------|------|
| `x86_64-linux` | System V AMD64 ABI；系统调用用 `syscall` 指令，不依赖动态链接器才能运行。 |
| `x86_64-windows` | Microsoft x64 ABI；PE 导入表只挂显式登记的系统 DLL，禁止把 CRT 当默认运行时。 |
| `aarch64-linux` | AAPCS64；ELF64 static PIE 自包含启动，内核页大小经 auxv 探测，不依赖动态链接器才能运行。 |
| `aarch64-macos` | Darwin AAPCS64 变体；Mach-O 64 PIE 经 dyld/`LC_MAIN` 进入，只导入 `libSystem.B.dylib`。 |

同一套语言语义必须在所有已登记目标上成立。调用约定、可执行文件格式和对齐可以因目标而变；类型布局若无 `#[repr(...)]` 约束，也可以因目标而变，但在给定目标上必须确定。

`i128` / `u128` 的语言布局在两个目标上都是 16 字节、对齐 16；`extern "C"` 的平台差异见[平台与 ABI 参考](platform-abi.md)和[类型](types.md)。

按目标裁代码用 `#[cfg]`，见[词法 · cfg](lexical.md)。被裁掉的项在该次编译中不存在：

<!-- docs-example: parse -->
```gugu
#[cfg(os = "linux")]
fn page_size() int {
    syscall_page_size()
}

#[cfg(os = "windows")]
fn page_size() int {
    win32_page_size()
}
```

## 诊断

编译器必须提供错误与 lint 两条通道，见 [词法 · 诊断](lexical.md)。错误阻止产出镜像。lint 默认按各级别处理：`warn` 不阻止产出，`deny` / `forbid` 阻止。禁止用类型错误冒充 lint（大拷贝、丢掉 `Result` 都不是类型错误）。

## 测试模式

编译器必须提供测试构建（与生产镜像分开），见 [测试](testing.md)。测试构建里 `cfg(test)` 为真，并链入测试运行器而不是只调用户 `main`：

```gugu
#[cfg(test)]
fn helper() int = 42

#[test]
fn uses_helper() {
    std.test.assert(helper() == 42)
}
```

## 不使用系统链接器

发布版 Gugu 工具链必须能从声明的 Gugu/native输入直接产生目标镜像，不把成功建立在调用宿主 `ld`、`link.exe`、`lld` 或其它系统链接器上。该保证只覆盖 Gugu 支持的闭世界镜像和[包构建](packages-builds.md)允许的 native输入，不承诺通用链接器的任意 `.o`、脚本或平台扩展语义。

内部符号解析、dead-code elimination、section布局、重定位和 ELF/PE直接写出由[x86_64 后端](../internals/backend.md)唯一规定。开发测试可以把系统工具用作结果对照，但不能成为发布命令的执行依赖或改变产物。

## 不用 libc 当语义层

语言的默认运行模型必须是：

- Linux：rt0 直接 `mmap` / `write` / `exit` 等 syscall，用户程序默认不链接 `libc`。
- Windows：rt0 / 最薄 runtime 通过 PE 导入表调 `ntdll`/`kernel32`，默认不链接 CRT。
- 标准库可以提供薄的 libc 绑定，供明确选择 FFI 的代码使用；这是库，不是语言的内存或字符串语义。

没有动态 FFI、可达系统 Resolver 或环境 API 需求时，Linux 产物是无动态解释器依赖的静态 ELF。程序显式配置 `extern "C"` 共享库导入，实际调用系统 Resolver、环境 API 或通过环境快照依赖它的 Command.spawn 时，编译器写出带目标动态解释器、`DT_NEEDED` 和重定位表的 ELF；仍由编译器直接写镜像而不调用系统链接器。仅 args/current_dir/set_current_dir、普通 fs、数字网络或空程序不因此引入 libc。环境能力按需使用目标 libc 的用户态 environ 与环境函数，不新增 Rust 语义执行体，依据见 [Linux environ](https://man7.org/linux/man-pages/man7/environ.7.html)。Windows 的 kernel32/ntdll 薄 IAT 属于默认启动依赖，网络功能按需增加 ws2_32 系统导入，进程和环境使用薄系统 DLL 而不链接 CRT，其它 DLL 必须显式配置。系统依赖只由已登记的内建功能身份推导，不能根据用户函数名或编译宿主库路径推断。导入库、精确符号名、Function/Data 种类、顺序与目标解释器路径都是编译 action 的输入；修改其中任何一项必须失效旧缓存。库名和符号名不得为空或含 NUL，同一外部符号不能重复登记或以冲突库、种类覆盖。Linux 的解释器必须是目标工具链提供的绝对路径，Windows 不接受 ELF 解释器配置。

## 目标镜像

可执行镜像包含目标 rt0、与该编译器构建配套的 runtime、标准库和闭世界用户程序。rt0 是平台入口而不是普通 Gugu函数；它只负责把宿主进程交给满足[运行时启动契约](runtime.md#rt0-and-startup)的环境。

编译 action 在最终镜像写出前可以保留经过验证的内存计划；该计划不是 ELF、PE、静态库或共享库。只有所有前置阶段成功且目标格式、入口、重定位与运行时必需 metadata 均通过验证后，才允许执行镜像写出。任一阶段失败都必须跳过写出 action，不得留下部分镜像或以外部 assembler、linker、解释执行或降级路径伪造成功；完整 writer 顺序见[后端内部规范](../internals/backend.md)。

镜像是否含动态解释器、默认系统导入、保留 metadata节和外部 ABI由[平台与 ABI 参考](platform-abi.md)唯一规定；内部 fragment、relocation、stack map和启动编码见[后端](../internals/backend.md)。主协程返回、panic、`process.exit`和 fatal之后的状态转换只见[运行时](runtime.md#process-lifetime)。

## 编译器内部表示

AST、HIR、GIR、LIR、query、单态化实例、精确根、stack switch、写屏障、object metadata和后端 relocation都是官方实现内部契约，分别见 [AST/HIR](../internals/ast-hir.md)、[comptime 与抽象分析](../internals/comptime-analysis.md)、[GIR/LIR](../internals/gir-lir.md)、[单态化与缓存](../internals/monomorphization-cache.md)、[栈图](../internals/stack-maps.md)、[GC 元数据](../internals/gc-metadata.md)和[后端](../internals/backend.md)。它们不是用户语法、库调用约定或跨编译器 ABI。

`check` 与 `build` 共用同一完整前端合法性判定；语法、配置、名称、类型、模式、初始化和 unsafe 检查不能因命令不同而跳过。任何检查失败都阻止下游表示及镜像计划形成。查询缓存命中必须保持诊断级别、附注、排序和源码展开归属，并将位置重新绑定到当前编译的源码表；缓存不得把旧源码表身份带入本次诊断。

官方工具链在形成镜像计划前还必须校验具体实例的低层表示：值的定义与使用、内存效果顺序、引用来源、清理出口和内部 effect region 都必须成立。冷编译与缓存恢复使用相同的校验入口；非法内部表示属于编译器内部错误，不能写出镜像计划或以另一条生成路径继续执行。该校验不引入用户级 move/borrow 门槛，也不能拒绝本来合法、需要延长存储寿命的引用。

实验性 JIT若存在也必须消费同一闭世界结果并满足本章公开语义；其分层编译、patch point和执行缓存只属于 internals，不能成为新的加载/反射能力。

## 编译闭包与产物确定性

闭世界集合从入口、标准库/runtime、测试/导出/`used` 根、comptime 显式引用和每个 late
comptime 的静态 callee 闭包得到；`cfg` 删除项不在集合中，而 `type_id[T]()`、导出或
`#[used]` 引用仍使对应定义可达。具体图遍历和实例键见[单态化与编译缓存](../internals/monomorphization-cache.md)。

可达边按具体实例的 body 归属收集：函数值即使经过擦除、作为参数传递或存入聚合，仍保留
其具体函数实例；闭包、协程 body 和局部 static 初始化器各自拥有调用边。一个接口的不同
具体接收者分别保留 vtable。泛型 body 的方法选择在类型实参闭合后重新确定，函数的
comptime 值实参也参与实例身份；不能把仍带类型占位的声明当作已闭合实例。

初始化顺序与调用边按声明所在的模块和定义身份区分。不同模块中同名的函数或常量不会合并为同一个初始化依赖。

实例图闭合后，编译器冻结具体类型集合与稠密 `TypeId`，再执行只读该集合的 late
comptime。`type_id_count()` 与 comptime `TypeId.as_int()` 不能反向参与类型形成、源码宏、
impl 选择或可达性；完整限制见[编译期执行](comptime.md#early-and-late-comptime)。无法形成
有限闭世界、late 求值试图新增依赖、缺失 lang item 或依赖无法解析都是编译错误。递归
泛型使单态化实例无法收敛报 `mono-divergence`（`E0052`）；实例总数超过实现上界报
`mono-instance-limit`（`E0053`）。
直接递归调用不断增大类型结构时，`E0052` 指向导致增长的调用表达式。例如 `wrap[T]` 在函数体内调用 `wrap([value])`，主位置是这次调用的 `wrap`，不是函数声明或外部首次调用。

late 依赖从已经可达的具体实例继续闭合，不使未使用的泛型声明成为无实参根。
全程序摘要按实例调用图的 SCC 求解，调用点只消费实际选中实例的已完成摘要。
共享定义上的安全检查只有对全部可达实例都已证明时才可省略；未知调用、未收敛 SCC、
运算符与协议派发的副作用不得被遗漏；内建 `Eq`/`Ord` 对字符串及含字符串聚合的比较必须保留其实际运行时依赖。公共摘要必须保留参数与私有状态的读写效果，
但不得把私有定义或本次编译的稠密编号作为可消费事实。

同一编译器构建身份、同一目标名、同一 target/harness/插桩、相同 feature 与相同输入字节
必须产生语义等价的镜像；源文件遍历顺序、哈希表随机种子、操作系统目录枚举顺序不能改变
符号选择、特化结果、测试收集顺序或 `TypeId.name()`。实现可以在非语义节中写入构建标识，
但可复现构建不得引入时间戳和随机标识。

编译输入包括所选 target 源树、解析后的锁图与 feature、标准库/runtime 源码、目标配置、
test/bench/插桩选择、build.gg 的已声明输入和输出、显式 FFI 导入配置、`embed_file` 读取的
文件、源码宏脚本/展开属性/生成文本、comptime capability registry、冻结 type universe、
late 常量结果以及被消费的跨 package 公共分析摘要。未由这些输入覆盖的环境变量、当前工作
目录、网络、系统时间和宿主进程状态不得影响语言级 comptime 结果。

同一 compiler session 内修改源码后，单态化与公共摘要求值必须与重新编译一致。
实例身份、签名/ABI 指纹和代码片段输入指纹分别表达实例、接口与实现；实现变化必须
使片段重新生成，而只改变无关定义编号不能改变公共摘要对象身份。

## 目标 ABI 与镜像错误

只有 `extern "C"`、导出符号、平台登记的镜像面和 rt0入口受[平台与 ABI 参考](platform-abi.md)约束。Gugu internal call、闭包环境、runtime私有对象 metadata、enum优化和默认字段布局都不是跨编译器 ABI；当前表示由[后端](../internals/backend.md)与[GC 元数据](../internals/gc-metadata.md)版本化。

ELF/PE 写出前必须验证所有重定位、节偏移、导入符号、栈展开信息和入口点均可表示；溢出、重复导出、缺失导入库或符号、非法节属性和目标不支持的重定位都是编译错误，不能产出部分镜像冒充成功。




