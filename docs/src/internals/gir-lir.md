# GIR 与 LIR

逐元素初始化证明分别合流 definitely-initialized 的交集与 maybe-initialized 的并集；
首次写入计划只适用于所有入口均未初始化、且声明位于每个外围循环内的数组。
planned array 的无初始化器声明重入时，GIR 先释放旧的零填充槽，再重新发出 StorageLive，
使 LIR 在新一轮写入前重置存储与根有效位；panic 不得再次释放上轮遗留的控制字。

本章规定 Gugu 的两个中间表示：GIR 是完成类型检查后的、目标无关且显式控制流的语义 IR；LIR 是完成具体布局和 ABI lowering 后、面向目标机器的 SSA IR。两者是编译器内部契约，不是序列化给第三方工具的稳定格式。
## stable fragment 复用与 changed-only pass

runtime artifact 当前固化源码而未携带可重用机器片段；运行时执行需求在同一个单态化闭包中形成，独立布局目录不进入 GIR/LIR 执行体。最终 image assembly 仍统一分配地址、验证 relocation 与重写 metadata。

GIR/LIR pass driver 消费现有 `Outcome::changed`/changed 标志：未变化时保留 body、fingerprint 和 payload，不重复 `Editor::finish`、完整 verifier 或 fingerprint；变化时在 pass 边界执行 verifier 和 fingerprint，最终 world verifier 仍保留。GVN key 使用固定字段顺序的稳定二进制编码，不能依赖 JSON 或局部 ID 的偶然顺序；key 覆盖 op、参数与结果的 `ValueType`——同一 `SymbolAddr(Data(i))` 允许按不同 provenance 发射（例如 `std.src.file()` 的 `string` 数据与 panic 位置的裸路径字节相同但 provenance 不同），只看 op+参数会把 `Ptr(GcHeap)` 与 `Ptr(Raw)` 错误合并。

GIR 的 Editor 按需拥有工作体：no-op 只借用原 body，第一次修改才复制；inline callee 索引只借用当前 pass 的不可变快照，变化结果在 pass 结束时统一提交。LIR Editor 接管原始稠密 arenas，连续 no-op pass 沿用同一工作图，最终直接交还原 arena，变化时才重建 SSA。poll 的循环与成本分析共享不携带栈槽/常量数据/环境元数据的只读 `BodyView`，类型接口不提供 `finish`，不能误生成不完整 Body。

`VerifySsaAndMemory` 与 `PrepareRegisterAllocation` 直接对原 LIR body 运行结构验证，不创建 Editor；x86_64 probe 成本按编译线程使用容量固定为 256 项的环形缓存，命中时不重新编码或分配，未命中项仍通过规范 probe lowering 计算，失败 lowering 仍采用保守成本。立即数只在已证明生成同一 form 序列的值域内合并，其它参数化 Op 保留完整身份；该上下文固定绑定当前二进制的 Linux probe/profile/form 表，不共享会话相关成本。无分支、无调用、无 allocation、无 safepoint 的单块标量 leaf 走线性成本路径；含循环或复杂控制流的 body 继续使用通用 SCC/预算分析。

降低阶段按 LIR 输入建一次点查索引：mono 摘要到实例下标、闭包定义到全部创建点、实例摘要的有序表分别代替逐 body 的实例表线性扫描、全具体 body 语句扫描与逐指令 `instance_exists` 重算摘要。索引只在输入不变时建立一次，查表结果与逐次扫描相同；不得在 lowering 或 world verifier 内重新引入按 body 重算的摘要扫描。具体 GIR 的调用绑定复用同一份按摘要排序的实例表：调用目标的签名查表与 fragment 定位共用一次摘要计算。
generic GIR 到 fragment 的映射按稠密 `DefId` 建索引；同一次闭包内多个实例共享同一 generic body 指纹，既不逐实例线性找 owner，也不重复编码同一个未改变的 body。

稀疏条件常量传播的固定点期间 CFG 不变，按稠密 block ID 一次构建入边表并保留边顺序；每轮参数合并只遍历对应入边，不对每个参数重扫全部边，也不复制未修改的参数列表。
单前驱块合并同时缓存入边数量与唯一边编号；合并只删除连接边并改变出边起点，因此只清除被移除块的索引，不逐候选重扫整图。
值活跃性沿后序向前驱传播，以同轮覆盖无回边路径；位图合并直接报告是否变化，不为比较结果复制前驱出口集合。求得的 may 固定点及块参数替换语义不变。
workspace 开发与测试复用唯一 dev 配置，使用 O3 优化，但保留 debug assertions、溢出检查及行号调试信息；没有独立 test 优化档。测试调度使用 `test-threads = "num-cpus"`，槽数随可用 CPU 数伸缩；重编译与协议用例按 2/3/4/6 槽权重限制并发，而非固定独占。默认单项 3 秒和全轮 120 秒门槛不变。

线性 leaf 与通用数据流都在 `POLL_BUDGET + 1` 饱和，不能因快速路径改变超预算摘要。块内指令成本先折叠成累加或 cut 后常量重置的传递函数，再执行 CFG 固定点。工作队列初始包含 RPO 内全部可达块，仅在入成本严格增长时重新入队；增长路径覆盖全部可达块时，只有未经过 cut 的路径才被提升到预算溢出值，cut 块继续传递固定后缀成本。只读分析先统一排除经过 trip count 与成本证明的有界回边；同一未修改 CFG 上多个计数循环共享入口成本传播，CFG 插点或 strip mining 后重新计算。verifier 直接拒绝剩余 poll-free 环，不再逐块重新构造 Editor 和重复分析循环。拥有型 Editor 同时接管 assembly 元数据，不先复制后覆盖。

完整管线固定为：

```text
AST -> HIR -> generic GIR -> monomorphic GIR -> LIR -> x86_64 machine code
```

不得绕过 GIR 直接从 HIR 生成机器码，也不得在 LIR 中重新执行 trait 选择、早期/late comptime 求值或语言级模式匹配。

defer 调用的注册复用普通调用的实参传递与变参物化路径，把齐次切片或异构元组参数包保存在 cleanup 动作中；执行阶段消费相同的具体函数签名与外调效应，不再另建省略参数打包的调用路径。

切片模式在 GIR 中保留引用的胖指针，并先以 `Len` 和长度比较建立成功边，随后才进入前缀与后缀测试、绑定。LIR 的 `ConstantIndex` 对数组使用静态长度，对切片尾部使用胖指针的运行时长度；它不负责决定模式是否匹配。rest 绑定使用既有 `Subslice`，数组子值按对应子数组布局复制，切片保留数据地址和截取后的长度。

## 权威边界

[值传递](../spec/passing.md)、[表达式](../spec/expressions.md)、[内存](../spec/memory.md)、[并发](../spec/concurrency.md)和[运行时](../spec/runtime.md)唯一规定 copy、defer、panic、GC可达性、等待与外部边界的可观察结果。HIR向 GIR提供已经按这些章节生成的语义计划；本章只固定计划的显式 CFG/operation表示和优化器不得破坏的不变量，不重新决定哪些出口执行哪些动作。

## 共同表示规则

GIR 和 LIR 分别以一个函数、闭包、初始化器或编译器生成 glue 为 body 单位。body 内的 block、local、value、statement、safepoint 和 source scope 使用从 0 开始的稠密 `u32` ID，并存入连续 `Vec` arena。边数无固定小上界，前驱/后继范围存入统一边表；不得为每条边单独分配对象。

所有 body 都带：

- `owner`：定义的稳定键与 session-local `DefId`；
- `signature`：规范化参数、返回类型和 effect；
- `source_scopes`：可恢复到 HIR span 的内联作用域树；
- `flags`：是否可 panic、可 suspend、可分配、含 unsafe 或属于 runtime glue；
- `revision`：GIR 的结构版本由 `GIR_REVISION` 固定；当前 GIR 为 16，LIR 为 45，concrete GIR schema 为 10，LIR build schema 为 49。

HIR 聚合与具体 GIR 布局按声明顺序保存枚举判别值，稳定类型键包含这张表。语义 GIR 的变体编号仍为稠密下标；LIR 在写入 tag 时映射到 repr 值，读取判别值、比较与根初始化时恢复该编号。128 位 repr 的高字为符号扩展，因为语言判别值必须是 `int`；低 64 位足以唯一辨认变体。

HIR `Location` 在当前 `SourceMap` 中恢复为保留文件编号、字节范围与展开身份的 `Span`。GIR 表达式 lowering、单态化派发/调用绑定和机器指令选择在失败边界附加当前位置；已有更精确范围时原样保留。query 错误缓存写入前完成位置归属，恢复时按逻辑路径绑定当前源码快照，不能缓存仅含错误文本的用户表达式失败。

成功产物不允许错误类型、未解析定义、未物化的早期 comptime 值或悬空 arena ID。引用、切片和身份句柄的目标类型先登记稠密编号，待外层值布局闭合后再展开，不能通过引用目标反向要求未完成的聚合传递类别。unit 是零字段聚合，可作为 Result 等构造器的零字节载荷。

GIR 复制传播只在同块定义之后、来源未重写且寿命未结束的读取点替换；跨块替换必须另有支配证明。写入投影时其基址与动态下标仍是读取，未能重写的语句和终结符使用也必须保留临时槽。`Ref` / `RawAddress` 观察槽身份，不能把快照的地址改成原绑定的地址。LIR 重写器的元数据锚点始终以原始指令位置为基准，插入指令与块合并不得改写该位置表；寿命与根初始化事件通过存活指令的 origin 重定位。

GIR 可以保存已经验证的 `LateConstRef`，但它必须指向当前闭世界成功的 late 结果表，不表示延迟执行用户代码；进入 LIR 前必须物化为标量常量或明确的类型 metadata relocation。每个改写 pass 必须在调试构建中运行局部 verifier；跨阶段边界必须运行完整 verifier。

concrete GIR 物化常量定义时，直接用 EarlyConst/LateConst 的已求值结果替换初始化 owner，
清除原初始化器的控制流、临时槽和调用绑定；运行时不得重新构造编译期已完成的常量表。
generic GIR 的关联常量保留声明、接收类型与 trait 实参；单态化记录具体 impl 依赖，
不为没有执行体的 trait 常量声明建立初始化调用边。concrete GIR 按该投影选择 impl，
把已求值且保留类型的常量物化到各实例，不能只按声明编号合并不同接收类型的值。
trait 约束上的默认常量仍保留为投影；选择 impl 后优先使用实现常量，仅在该实现省略同名项时使用 trait 默认值。
generic GIR 不为 const owner 的编译期复制登记 `large_copy` 位点，build schema 为 29。
LIR 将纯 bit 聚合常量按目标字段偏移、浮点位宽和对齐序列化进只读 data，填充字节固定为零。
仅赋值一次、未取地址且没有写投影的编译器 Temporary 可直接绑定该只读地址，索引只读取所需元素。
User 局部槽、按值参数以及取地址的副本仍使用独立可写存储，不能把常量别名传给可修改引用。

## GIR

### 设计目标

GIR 对应 Rust MIR 的显式 place/CFG 作用和 Go SSA 之前的语义 lowering 边界，但保留 Gugu 自己的语义动作：值描述符复制、COW 封存、resource 租约、精确 GC 写屏障、协程 suspend 和 panic 清理。generic GIR 可以含类型/常量参数；monomorphic GIR 不可以。

GIR 不是 SSA。local 可以在不同控制流点多次赋值，初始化状态由数据流分析验证。这样模式绑定、`defer`、panic 清理和复合 place 写回不需要在前端提前构造 phi。

### body 与 local

```text
GirBody {
    owner,
    generic_params,
    locals: IndexVec<LocalId, GirLocal>,
    blocks: IndexVec<BlockId, GirBlock>,
    source_scopes,
    cleanup_regions,
    no_safepoint_regions: IndexVec<NoSafepointRegionId, NoSafepointReason>,
    entry: BlockId,
}

GirLocal {
    ty: TyId,
    kind: Return | Argument | User | Temporary | SpillCandidate,
    mutable: bool,
    address_taken: bool,
    source_scope: SourceScopeId,
}
```

`LocalId(0)` 固定为返回槽，之后按参数声明顺序分配参数，再按 HIR 前序顺序分配用户 local 和临时值。compiler pass 新增的 local 按 pass 顺序追加，不能插入并重编号既有 local。ZST local 仍有 ID 以承载生命周期和诊断，但不要求分配机器存储。

### place、operand 与 rvalue

`Place` 是 `LocalId` 加投影序列。投影封闭为：

- `Deref`；
- `Field { index, field_ty }`；
- `TupleField { index, field_ty }`；
- `Index(LocalId)`；
- `ConstantIndex { offset, from_end }`；
- `Subslice { from, to }`；
- `Downcast(VariantId)`；
- `OpaqueCast(TyId)`。

`Downcast` 只为当前枚举选定变体。降级 `Field` 或 `TupleField` 取得载荷字段后，后续投影从字段类型的默认布局开始；内层枚举由自己的 `Downcast` 选择变体。

`ConstantIndex { offset, from_end: true }` 的 `offset` 是从尾部起计的 1 基距离：`1` 是最后一个元素、`2` 是倒数第二个元素；`from_end: false` 的 `offset` 仍是从头部起计的 0 基下标。

投影序列存入 body 级连续 pool，`Place` 只保存 base 和 range。一个 place 中所有会执行用户代码或 panic 的下标表达式必须先求值到 local；投影本身不能隐藏调用。需要跨越后续求值的动态下标、解引用基址、切片和集合句柄必须保存已求出的值，不能把可改写的用户 local 当成快照。内联结构体和数组仍然就地投影，不因固定目标而复制整个聚合。构造区间或切片时，起点的临时槽同时供边界检查和实际运算使用；字符串接收者在端点求值前保存 COW 快照。数组引用和切片的原生 `for` 从同一已保存接收者读取长度和各轮元素。内建复合赋值在右侧求值前保存左值，右侧返回后再检查、运算并向原位写回。方法接收者按派发记录的解引用次数在原槽上追加 `Deref`，引用形参再对这个投影做 `Ref`；不能先复制被引用聚合再借用副本。`std.ptr.addr_of` 的实参是位点：降成 `RawAddress` 时必须保留该位点的投射链，不能像按值实参那样先求值成临时量再取址——那样拿到的是副本的地址，写穿与对象内偏移都不再成立。

`Operand` 固定为 `Copy(Place)`、`MoveInternal(Place)`、`Constant(ConstId)`、
`LateConstRef(LateConstKey)` 和 `Function(MonoCandidate)`。`MoveInternal` 只表示编译器已经
证明源槽在该路径不再读取的存储转移，不改变语言的按值传递语义。`LateConstRef` 只允许
引用前端已经封闭、并在当前 `TypeUniverseKey` 下成功求值的标量；它不能触发 evaluator。
`Rvalue` 固定包含：

- `Use`、`UnaryOp`、`BinaryOp`、`CheckedOp`、`Compare`；
- `Aggregate`、`Repeat`、`Discriminant`、`Len`；
- `Ref`、`RawAddress`、`Cast`、`FunctionValue`、`DynErase`；
- `ValueCopy`、`CowSnapshot`；
- `AllocObject`、`AllocArray`、`StackSlotAddress`；
- `Intrinsic`。

整数操作在 GIR 中携带确定的类型与语言溢出语义；浮点操作携带严格 IEEE 模式。`CheckedOp` 仅用于除零、移位输入、下标、容量和内存大小等真实 panic 条件，不重新引入 debug/release 算术差异。

显式内建运算符方法和普通方法共用实参准备路径。先按派发签名完成接收者投影、借用和右操作数求值，再消费调用点的 `CheckedOp`。内建复合赋值方法通过首个引用实参的 `Deref` 投影读改写，调用结果另置为 `()`；不能向返回槽写入数值，也不能借用接收者的副本。

复合赋值的算术检查与左侧下标的边界检查可能使用同一个 HIR 表达式编号。GIR 按检查种类分阶段发射：定位下标时只消费定位检查；求值右侧后、执行算术前才消费除数和移位量检查。普通槽、内建下标与经 `index_set` 写回的下标遵循同一时序。

### statement

每个 `GirBlock` 是按顺序执行的 statement range 加一个 terminator。statement 固定为：

- `StorageLive(LocalId)`、`StorageDead(LocalId)`；
- `Assign(Place, Rvalue)`；
- `SetDiscriminant(Place, VariantId)`；
- `ValueAction { action, place, descriptor }`，其中 action 为 `Copy`、`Publish`、`Drop` 或 `Forget`；
- `ResourceAction { action, place, descriptor }`，其中 action 为 `AcquireLease`、`ReleaseLease`、`Transfer` 或 `Finalize`；
- `GcWrite { owner, destination, value }`；
- `Pin { place, token_local }`、`Unpin { token_local }`；
- `ScopedViewBegin { source, mode, token_local }`、`ScopedViewEnd { token_local }`；
- `SafepointPoll(SafepointId)`、`StackCheck`；
- `NoSafepointBegin(NoSafepointRegionId)`、`NoSafepointEnd(NoSafepointRegionId)`；
- `Atomic`、`Volatile`；
- `CoverageCounter`、`Nop`。

### Scoped borrowed view

`ScopedViewBegin/End` 只由标准库 `with_ref`、`with_read_ref`、`for_each_ref` 的 lang item lowering生成。`source` 是 map entry、锁保护槽或其它稳定 descriptor place；`mode` 为 `ScopedRead` 或显式 `ScopedWrite`，`token_local` 是不含 managed pointer 的 runtime view token。begin取得结构访问 lease并把 source/value descriptor登记为临时 root/epoch，end在 callback正常返回和每条 panic cleanup边上消费 token；两者不能被普通 `Ref`、`ValueCopy` 或 `MoveInternal` pass替换。

callback body的 `ScopedRead` projection携带只读 access mode，即使源码类型表面写作 `&T` 也不能形成写入 place；只有声明 `ScopedWrite` 的 API可以生成可写 projection。HIR/GIR verifier必须证明 token只在 callback动态 extent内使用、每条出口恰有一次 end、view未写入外部槽/返回值/closure capture/foreign frame/跨协程消息，且所有可达 callee满足[函数与闭包](../spec/functions.md#scoped-borrowed-view-callback)的 no-suspend/no-escape 规则。普通 safepoint可以出现在 view内，但 suspend、可能挂起的 lock/I/O/foreign call 和未登记动态分派必须拒绝。

view lease阻止同一容器的结构性写入、rehash、树旋转或 backing replacement；collector如在 callback内移动对象，必须依据 token更新 descriptor和 projection，不得把整个容器隐式 pin住。`ScopedViewEnd`完成后才允许结构写入继续，token、临时 root和 epoch必须同时闭合；未闭合 token、generation不匹配或 source relocation未修正是 verifier/runtime invariant failure。

语言级普通赋值在具体类型已知后必须展开成所需 `ValueAction`/`ResourceAction` 和最终 `Assign`；优化器只能在证明不改变观察结果时删除动作。向 GC 可达对象的引用字段写入必须成为 `GcWrite`，不能退化为裸 `Assign`。

COW 死复制消除只对未取址且未标记 `pinned_storage` 的局部槽应用局部活跃性证明。被闭包捕获的 string 即使没有显式局部读取，也会经环境中的 cell 访问，必须保留初始化快照；GIR pipeline revision 8 使旧的消除结果失效。

资源捕获沿用 `Resource` placement 的受管 cell：闭包环境保存该 cell 的精确根，创建者与闭包共享同一槽。`pinned_storage` 阻止词法退出释放捕获槽，收集器在 cell 不可达时通过 descriptor 结束其租约。`Spawn(Body)` 的环境使用 direct cell，发布前对资源捕获执行 `ResourceTransfer` 标记控制页为 shared；此动作不增加租约，任务执行完也不提前释放仍可达的捕获槽。单态化需求收集在 `Spawn` 处登记 `resource_transfer` 源入口，使该隐含调用与显式 GIR 调用进入同一可达闭包。

`Nop` 只在 pass 保留 source location 时临时存在；离开 GIR 优化管线前必须删除。

GIR `StackCheck` 携带本函数 `required_frame`，语义是“在建立 frame前，以一次 current-coroutine `stack_check` load同时验证容量与 pending poll poison”。任何 pass都禁止把它拆成 processor poll load加容量 load或交换成两个独立分支。taken edge固定进入 `MorestackEntry`：先把 entry roots发布到 coroutine scratch并切 system stack，按 GC stop、允许的 preempt、重新读取 stack bounds与必要 growth的顺序处理，再重试同一个 `StackCheck`。

### `NoSafepointRegion` {#no-safepoint-region}

`NoSafepointRegion` 是 compiler/runtime内部的结构化 effect region，只能由 `LowerConcurrency` 或登记的 runtime intrinsic生成；用户源码、attribute、inline asm和外部 package都不能直接构造任意 region。`NoSafepointReason`封闭为 `RuntimeLock`、`OwnershipPublish`、`RootPublish`，region ID按 body内 begin出现顺序稠密分配。

当前登记的 publish 路径为 `std.runtime.ownership_publish`（`OwnershipPublish`）与 `std.runtime.root_publish`（`RootPublish`）。HIR 的 runtime intrinsic 直接进入 GIR 就地展开，不依赖普通函数定义的简单名称匹配，也不形成 callback 或 unwind 边。地址与值先在区域外求值，begin/end 恰好包住一条句柄 `Assign`；需要的 GC 写屏障在 LIR 中展开，并在区域外预留。当前 publish 的 begin/end 位于同一 block；预留 pass 用栈匹配边界，每次插入后重新定位后续未预留 region，跨 block 区域在该 pass 中报告内部错误。

begin/end marker本身不产生机器指令，但从 GIR优化到最终 poll placement一直是不可跨越的 effect fence。region必须正确嵌套、单入口、单出口；成功取得 runtime lock的 CFG edge以 begin作为第一项，unlock完成后立即 end。lock acquire的 contention/park edge、barrier refill、payload准备和随机采样都必须位于 region外。

region内部禁止 CFG backedge、普通/foreign call、可能 panic/unwind的操作、allocation/refill、`SafepointPoll`、`StackCheck`、park/suspend、blocking atomic retry和带 slow edge的 write barrier。只允许无 backedge的普通机器操作、单次 atomic/volatile、已预留 permit的 barrier以及 direct `PollFreeLeaf`；target legalization后的全部路径cost必须不超过 `POLL_BUDGET`。region超限或含禁止 effect是 official runtime/compiler内部错误，不得扩大 budget或把错误转嫁为用户实现限制。

poll placement把整个 region视为不可切分的单个 cost segment，只能按累计路径预算在 begin前或 end后放置 poll。后端验证完 marker与机器范围后把 marker编码为零字节，所以 region不会给无竞争临界路径增加 load、branch或 stack map。

### terminator

terminator 固定为：

- `Goto { target }`；
- `SwitchInt { value, targets, otherwise }`；
- `Call { callee, args, destination, normal, unwind, call_kind }`；
- `Return`；
- `Panic { payload, location, unwind }`；
- `ResumePanic`、`Abort`、`Unreachable`；
- `Suspend { reason, resume, cancelled, safepoint }`；
- `SelectCommit { cases, ready, suspend, safepoint }`。

`Panic.location` 固定为原始 panic 表达式位置，包括编译器生成的检查失败与 channel send 取消；它不从 block source 推断。LIR lowering 使用 `SourceMap` 将该位置转为只读常量路径、1-based 行号和列号，通过 `RuntimeCall::Panic` 的显式 ABI lanes 传入镜像 runtime；常量内不含指针，因此复用普通 `Symbol::Data` relocation。`ResumePanic` 的机器入口取出已展开帧的调用者返回 PC，在 unwind 表中查找该调用点的 landing：外围清理 landing 完成后再次进入 `ResumePanic`，最近的 `std.panic.catch` landing 则以 `PanicTake` 取得消息与原始位置并构造 `Err(Panic)`。传播时以精确返回 PC 查询调用者安全点，接受普通返回与挂起返回类别；函数表中存在调用帧却没有该 PC 的 landing 仍属 fatal。未遇到捕获边界时沿既有协程完成路径交付未处理 panic。`BuildGenericGir` 当前 schema 为 37，包含 defer 的统一调用准备、切片模式长度检查、Range 值端点快照、PanicTake 捕获边及异常出口的独立存储状态；LIR build schema 为 49，包含协程局部槽定位、动态切片下标、显式枚举判别值、受管静态槽根登记、通道结果分支构造及 PanicTake runtime 调用。

`Panic` 保留单字句柄 ABI。字段投影先读句柄，再从自持记录的偏移 0 和 16 取得 `string` 消息和 `std.src.Location`；位置内部继续按普通字段投影。`OnceLock` 与 `timeout` 共用 `panic_rethrow`，在恢复六字记录后走 `ResumePanic`，不把重新传播点当成原始调用点。
返回 `!` 的普通调用保留原有 unwind 边并以 `Unreachable` 终止 normal 块，不将不存在的返回值复制到分支合流槽。

编译器生成的 panic payload 固定为 `string`，即使源码 owner 没有显式引用该类型。HIR primitive type table 必须包含 `string`，具体 GIR 在该 owner 中为消息字面量物化对应类型和布局；不能把缺失的 owner-local 引用降为 `unit`，因为那会使 `RuntimeCall::Panic` 缺少消息 ABI lanes，并破坏 runtime glue 签名校验。冻结类型宇宙对含 panic 检查、panic 效果或 suspend 操作的 owner 登记相同类型键。

`Suspend` 保存 stable resume/cancelled successor和该点活跃 local，不在 GIR重新决定取消值或协程寿命。`cancelled` 只出现在 `ChanSend` 以及含 send 的 `SelectCommit`：该边指向固定 payload「send on closed channel」的 `Panic` block，其它 suspend 理由不得发明取消值。`SelectCommit` 只引用 HIR已经固定的一次求值临时槽、case index和提交 operation。机器 context与等待记录由后端/调度器建立。

### cleanup 与控制流

HIR为每个控制流出口提供 `CleanupPlan { exit_kind, action_range, destination }`；action已按[表达式](../spec/expressions.md#defer)和[值传递](../spec/passing.md)排好顺序并保存注册点临时槽。GIR构造器不能按 `return`、panic或循环种类重新推导动作，只把相同 action suffix intern成共享 cleanup block并连接 normal/unwind edge。调用和检查的异常边取 `Expression.unwind_plan`，局部 static 初始化取 `Statement.unwind_plan`；作用域入口快照不包含后续注册，不能作为这些边的替代。

cleanup block的输入先保存到独立 local；正常链以 `Goto/Return` 结束，unwind链以 `ResumePanic` 结束。构造后 verifier逐出口比较 GIR action ID序列与 HIR `CleanupPlan`，差异是内部错误。返回值、deferred call环境和 resource动作的求值时点都来自 plan，不由 CFG共享改变。

HIR同样提供保持源码臂优先级的 pattern matrix。GIR把它编译成判别值、长度和标量比较 decision DAG；单变体聚合（record/newtype）没有判别字节，构造器测试只做字段比较，不产生 `Discriminant` 读取。共享测试只能读取已物化临时槽，leaf保存原 matrix row ID。verifier用 row ID检查守卫/臂优先级，不在本章另写一份模式语义。模式绑定先于守卫发射：守卫读取模式绑定，绑定必须已在当前块定义。

`if`/`while` 条件里的 `let` 链不经过布尔合流块：每个 `let` 段的模式测试直接把 ok 路径分支进后续段或分支体，绑定发射在 ok 路径的块内，失败路径直接指向 else/exit。SSA 封口要求被读变量在目标块的全部前驱路径上都有定义，而模式绑定只存在于匹配成功的路径上，因此「绑定路径与失败路径合并出布尔再统一开关」的形状是非法的。

结果为 unit 的 `if`（包括没有 `else` 的 `if`，以及语句位置丢弃分支值的完整 `if` / `else if` 链）：分支仍完整求值并执行副作用，但丢弃其尾值，在合流目标写 unit；不能把链式方法返回的引用等尾值复制进零机器分量的 unit 槽。分支发散时不产生通往合流目标的正常边。

`ScopedViewBegin`/`ScopedViewEnd` 成对出现：view 存活区间禁止 `Suspend`/`SelectCommit`，禁止把 token 或投影逃出配对区间，每条出口恰有一次 end。`NoSafepointBegin`/`End` 只能由 `LowerConcurrency` 或登记的 runtime publish intrinsic 产生；用户表达式不得直接制造任意 region。

### generic GIR 构造

`BuildGenericGir`（编号与当前 schema 见 [query 注册表](monomorphization-cache.md#query-registry)，输入域 `gugu-build-generic-gir-v2`）在冻结 HIR 上为每个 owner 构造一份 generic body；键是 owner 的单元依赖指纹——owner 带类型表（表达式类型、局部、模式、分派、调整、检查、可变参数调用、借用约束）按 `hir::Type` 展开的传递闭包，加上闭包内定义的稳定键与签名，不再折叠世界 HIR 指纹，因此改动某个用户模块不会让其它模块的 body 失效，经结构/前驱/`StorageLive`/`StorageDead`/cleanup 序列/cancelled/scoped view/`NoSafepoint` verifier 后写入 `GirWorldV1`。`FrontendOutput`、`BuildIr`、`ImagePlan` 与 `ActionInputs` 消费该 world；`-Zdump-gir` 打印稳定文本 dump（见[工具链 CLI](../spec/toolchain-cli.md#development-interface)）。差异诊断为 `E0055`。

schema 43 在块的正常退出边接入 `end_plan` 前保存块值。尾表达式若直接引用参数或局部槽，按原有传值规则取得临时值；已物化的临时值直接复用。清理动作仍读写原槽，合流后使用保存的值。即使没有退出动作，若下一步把块值当作投影或遍历的基底，也必须先从尾表达式的原槽分离。

schema 42 在首次降低原生数组与切片的 `for` 迭代对象时请求 place。嵌套数组的下标随投影固定，后续逐项从同一行读取，不预先物化整行。迭代对象求值若提前退出，则不构造循环；用户迭代器仍按值派发。

schema 41 将带绑定的 or 模式降为各候选独立的取值路径。顶层候选匹配后按自身投影复制到共同的局部槽，合流后才执行守卫或 `let` 链的下一段。嵌套 or 在整个外层测试通过后从原 place 判别，不重复执行被匹配的表达式。互斥分支各自从相同的局部初始化状态开始。

schema 40 起按 HIR 参数模式的声明顺序与类型建立函数签名和实参槽，不按绑定个数展开。简单名称直接复用参数槽；通配符保留参数位置但不引入名字；其它不可驳模式在入口处按 `let` 的规则将各部分绑定到独立局部槽。

降低具名 `Construct` 时依次求值 HIR 原顺序中的每个表达式，立即按传值规则保存，再用 `FieldValue.field` 放进对应的声明槽。普通 `Aggregate` 的操作数按字段声明顺序排列；union 只有一个操作数，选中的字段号仍单独存入 `AggregateKind::Union`。schema 39 使旧的按书写位置装配字段的缓存失效。

异常出口生成 `StorageDead` 时保存并恢复正常路径的存储状态；初始化守卫构造 unwind 边不能令正常边已有的局部 static 地址槽再次 `StorageLive`。

局部 static 的别名槽与传递给嵌套闭包的捕获槽统一具体化为 `&T`，依据 HIR 静态声明与捕获源身份识别。mono 在冻结类型表和环境 descriptor 时登记相同的引用类型；闭包读写通过别名解引用到原静态槽。`StaticRef` 沿既有存储域定位后显式转换为安全引用，使受管协程槽的别名也进入 GC 引用链。实例 query schema 为 13、mono world schema 为 8、concrete GIR schema 为 8，使旧的静态别名类型与环境布局失效。

构造器把 HIR `CleanupPlan` intern 成共享 cleanup block：相同 `(chain, action 序列, destination)` 复用入口，终点不同的链不能共用。每个出口重新降低 defer body，表达式缓存不跨清理出口复用。`break` / `continue` 按循环表达式自身的 scope 查找控制流帧，不能使用嵌套块的 scope；目标丢失时报 invariant。`defer ret` 的 `Flag` 出口以 `Assign`+`SwitchInt` 守卫，`Chain` 出口以 `DeferChainPush`/`Pop`/`Action`/`Env` 消费。隐式返回走 `Owner.return_plan` 再 `Return`。`LocalId(0)` 是返回槽，参数按 HIR 绑定顺序，其余为用户 local 与临时值。

循环帧显式记录 `continue` 目标：`while` / `loop` 指向头块，普通迭代器 `for` 指向调用 `next()` 的头块；Range、数组和切片的原生 `for` 指向独立的游标推进块。循环体正常结束与 `continue` 的清理链都在推进块汇合，递增一次后才返回条件块；即使循环体以无条件 `continue` 终止，也必须生成该推进块。`break` 的清理链直接连接退出块。

Range 原生循环按迭代对象的类型识别，不依赖 HIR 是否仍是区间字面量或模式是否绑定名字。字面量按从左到右顺序各求值一次并立即保存端点，不构造中间聚合；其它表达式求值一次、解引用至 Range，再复制 start/end 字段。两者得到独立游标与终点槽后共用循环 CFG，不进入数组/切片的下标投影。`BuildGenericGir` schema 25 使旧的区间降低结果失效，内建物化版本表直接消费该版本。

`AbstractAnalysis` 在 generic body 上求固定点，证明写入 `AnalysisWorldV1.proofs`。单态化替换仍由 `InstantiateGir` 从 HIR 收集边；不得从 HIR 再造一份平行分析 CFG。

### 值传递与 placement 展开

构造期按 [传递](../spec/passing.md) 把赋值、参数、返回、模式绑定、聚合字段、`dyn Any` 擦除与 channel send 展开为 `ValueAction` / `CowSnapshot` / `ResourceAction` / `Assign`，不另造平行 IR。位值发 `ValueAction::Copy` + `ValueCopy`；身份句柄发 `ValueAction::Copy` + `Use(Copy)`；`string` / `ByteBuffer` / `Bytes` 发 `CowSnapshot`；`ResourceCell` 先 `AcquireLease` 保护源，再对已初始化的非返回目的槽 `ReleaseLease`，最后 Assign。初始化状态按 local 下的实际投影前缀记录，不以投影池范围编号作身份；兄弟字段互不覆盖，全部字段复制完成后才将父聚合标为完整。聚合赋值与退出释放逐一处理已初始化的 resource projection。间接调用在首个实参之前保存函数值，普通调用与 `defer` 注册都复用这一路径。按值接收者、派发实参和二元运算的按值左操作数必须在后续求值前物化；自动借用按调整后类型判断，已经从数组引用转成切片的实参不能再取一次地址。调用实参先拷到临时槽再 `MoveInternal`；LIR 把资源值复制到调用参数暂存区后用 `ValueForget` 清空来源的资源叶，不增加第二份租约。`StorageDead` 前对已初始化的 resource / 未知类别的用户与参数槽 `ReleaseLease`。资源栈槽在入口清零并保持到函数出口；正常返回与 panic 展开统一释放剩余临时租约，已经释放或移动的资源叶为零，因此不会重复释放。返回槽搬入 sret 后执行 Forget，不在 callee 中释放交给调用者的租约。被捕获的 resource local 通过环境中的 cell 根延命，不在创建者退出时释放。分析不确定的泛型参数走 Copy + CowSnapshot + AcquireLease。超过 64 字节的按值位结构体记入 `GirBody.large_copies`，query 外按属性求 `large_copy`（`E0056`，默认 warn；`deny`/`forbid` 使 Frontend 失败且无镜像）。

内部 `MoveInternal` 消耗具体来源槽，复制传播不得把它替换成原始值槽，否则 Forget 会清空错误的资源实例并泄漏租约。`ArrayToSlice` 对数组引用取引用值本身作为 data，不能再次取保存引用的临时槽地址；长度由数组类型确定。

数组初始化计划使用原绑定的正常栈或堆存储，不引入暂存数组或出口复制。存储建立时全零填充，
栈根字节一次性置位；根扫描跳过零字，资源释放把零控制字视为无动作。只有正常范围循环出口
将数组提升为 `PlaceInit::Whole`，后续覆盖按普通规则释放旧租约。计划 store 禁止旧目的租约释放，
完成复制后立即结束 RHS 自有临时租约；调用结果只在正常后继记为已写入，不能因未记录而漏释放。

栈根表是 enum 变体的并集，初始全零可追踪不表示以后能无条件追踪标量载荷。
`SpawnTarget::Function` 与 `SpawnTarget::Method` 和普通调用一样携带 `CallSite::Expression`。前者只在首操作数保存函数值，名字传播、复制消除与类型物化都重写这一份；后者只保存派发编号，操作数直接从接收者开始，不伪造 unit 占位。LIR 从本次实例的 `call_targets` 精确绑定子协程入口，复用同步调用的捕获环境参数路径；不允许按方法定义号取第一个实例，也不依赖泛型 trait 声明上的函数编号。擦除函数取适配入口并把环境保留为实参；动态方法通过接收者自己的表头后方法槽加载同一 shim。按值 `dyn` 传递数据和表；`&dyn` 在启动点保存一份带类型描述符的胖对，只复制句柄而不复制载荷。两条路径都由参数包保活环境或数据，不把代码和表地址列为根。

协程参数包按内部 ABI 独立推进整数与浮点车道。浮点值按原类型写入 16 字节槽的低位，槽内剩余字节保持零；禁止把 `f32` 数值升宽为 `f64`。直接返回浮点标量时，`spawn` 的 `result_kind` 携带 `COROUTINE_RESULT_FLOAT`，供调度器读取浮点返回寄存器的原始位。

直接返回的两个整数车道按实际位置分别编码根种类，不跳过非根车道。函数值的第一字是代码地址，不登记为根；第二字是环境，`result_kind` 将 Direct 编码左移 `COROUTINE_RESULT_SECOND_SHIFT`。即使函数没有捕获变量，车道位置也不变。

`spawn_argument` 从已准备的实参副本交接。间接 ABI 的按值参数用与 sret 相同的 `spawn_payload` 路径按实际类型分配，由参数包直接根保活，不能把调用方临时地址交给异步入口。包含资源的载荷使用 `Resource` placement；`ValueTransfer` 发布并搬运资源，`ValueForget` 清空已移交的源槽。入口复制到参数槽后同样清空中转载荷的资源字段，不重复取得或释放租约。

LIR query/world schema 为 49、body revision 为 45，包含逐根动态字节地址、C 聚合自然对齐、零大小 dyn 载荷分配、scoped callback 的 view 参数车道、函数句柄入口适配及协程 sret 参数包定位，以及按协程定位的 static、切片模式下标、整数 repr 判别值、受管静态槽的根登记调用、通道结果的分支构造及 Panic 记录字段投影、Any 类型查询与恢复的直接降级。
受管 sret 和间接按值入口参数均按内部指针追踪，以覆盖调用方栈槽和可移动的协程载荷对象；C 回调适配器中的原生参数包仍保持 Foreign 来源，不通过 pointer cast 提升追踪权限。

`try_send` / `try_recv` 的 Result 按 runtime 状态分别构造成功与失败变体。成功时才复制接收载荷，失败时才写错误判别字；不能把两个变体依次写入同一联合载荷槽，也不能在失败时读取尚未交付的接收临时槽。

`dyn Trait` 擦除为具体值分配受管载荷，并写入编译期 vtable 地址。即使具体值是 ZST，载荷也至少分配一个物理字节，避免零字节分配返回的空地址进入受管引用；类型描述符、`size_of` 与值复制仍按原有零大小布局处理。

成功元素写入后，LIR 用 `RootInitAddr(slot)` 取得帧内逐根字节基址，计算
`index * element_root_count + field_root_index`，再按当前活动变体复位和置位。
发射量取决于元素形状，与外层数组长度无关；没有按下标枚举的选择 CFG。
动态字节写入不产生静态 must 初始化证明，栈图始终保留相应 gate。堆对象继续按类型描述符
中的 repeat/switch 程序追踪实际变体。RHS 临时值保持根直到存储完成，panic 使用既有零槽清理。

place 与 value 消费共享一条表达式构造路径：字段/下标/借用消费者只构造投影，`Dereference` 调整继续延长原 place，不提前把被引用聚合复制到临时槽。真正的 value 消费才物化最终投影，并执行该值自己的传递动作。由字段取地址产生的引用因此仍指向原槽；仅为了形成 place 不应触发 `large_copy` 或 COW/resource 复制。

`std/text.gg` 保留 `string.normalize` 入口与 `NormalizationForm` 定义，对 ASCII 直接返回原值，其余文本按形式选择分解与重组规则。`std/text/unicode.gg` 使用当前切片的 `chars()`，在托管缓冲内完成分解、稳定规范排序及可选重组。规范化表中的三位 7-bit 数值与分段、大小写数据共用 `read21`，缓冲槽里的三个完整字节仍按 `read24` 读取。Hangul 使用算法分解与重组，不要求表内逐项列出。

分段扫描和大小写映射复用输入的 UTF-8 字节视图。每次查找下一个字素或单词的结尾时只取一次相关属性表的字节视图，前瞻词中标点时也复用同一份单词边界表。两个相邻的 ASCII 标量只有 CR LF 相连；若后一个标量不是 ASCII，扫描从原起点执行完整字素规则，保留组合符等上下文。

混合文本中的 ASCII 直接按字节映射，其余标量查完整大小写表。预计算长度时若没有任何标量需要映射，直接返回原文本，不创建输出缓冲。小写转换只在写入大写 Σ 的映射时向两侧查找最近的非 Case_Ignorable 标量；相邻的 Σ 会截断查找，连续忽略字符只需按方向扫描。普通 σ 与词尾 ς 的 UTF-8 宽度相同，预计算输出长度时不用查询上下文。

`std.text.Bytes` 与 `std.io.ByteBuffer` 走上面的 `CowSnapshot`。复制封存 backing，之后修改的一侧分离，旧快照字节不变。runtime 参照模型的宿主大小写数据为 Unicode 18.0.0，规范化与分段依赖表为 17.0.0；它们的实际版本进入编译器身份。目标可执行文本 API 使用固定 Unicode 17.0.0 数据：`runtime-builder/build.rs` 从随附 UCD 生成 7-bit 编码的有序映射/属性范围表，仅写入构建目录，再作为标准库源参与既有 artifact 身份。`std/text/unicode.gg` 用二分查找读取表，ASCII 大小写与 case folding 先检查是否需要修改；未改变时共享原快照，否则一次分配并直接映射。非 ASCII 输入先计算输出长度，只有需要映射时才分配缓冲并二次扫描写出结果。grapheme/word 迭代器扫描 UAX #29 状态，覆盖 Indic conjunct、emoji ZWJ、Regional Indicator 与忽略字符规则；行迭代只在强制换行处切分，保留 CR LF 与终止符。所有迭代器保存创建时的 string 快照，返回快照切片；无需新的机器操作或独立 Rust 运行时实现。官方 GraphemeBreakTest/WordBreakTest 固定向量在进程内执行同一 Gugu LIR，回归覆盖全部边界规则。

阻塞 I/O 原语在 LIR 是 `RuntimeCall::BlockingIo`，`CallKind::ForeignBridge`，`may_suspend = true`。`op` 固定为 0 read、1 write、2 seek、3 fill；`cancel` 表示该调用携带 `CancelToken`。timeout 是操作开始时捕获的状态，不进每个 LIR 操作数。每条 `BlockingIo` 同时计入普通 `ForeignBridge` 站点与 `blocking_io` 站点，因此 `blocking_io <= ordinary`。`std.fs` 的源码调用现已通过私有 `RuntimeMachineOp::FsStart/FsPoll` 提交和收取原生文件请求。`FsStart` 同时计入普通 bridge 与 `blocking_io` 站点；组合函数、路径编码和错误映射保持 managed 调用。旧 `BlockingIo` 形状保留在尚未迁移的 trait 接缝中，不是文件操作的执行入口。私有 `AllocBytes` 复用数组分配；`StringBytes` 与 `StringFromUtf8Unchecked` 只转换受管 data/len 表示，不把受管地址交给 worker。字符串比较通过 `string_compare` 按 UTF-8 字节词典序比较内容，与 backing 地址无关。`+` 作用于 `string` 结果时降成 `RuntimeCall::Concat`，实参按显式 ABI 车道展开为 `(data, len) × 2`，返回侧走 `runtime_result` 的 sret 车道；`utf8_boundary` 检查降成 `RuntimeCall::Utf8Boundary`，固定四车道 `(data, len, start, end)`，缺省端点在 lowering 归一化。两者都是 `std/text.gg` 中的 Gugu 实现，登记为 glue `Item` 并由 mono 收集的类型定向 demand（按实例类型实参代入后，赋值目标的具体类型为 `string`）实例化。

网络平台边界使用私有 `RuntimeMachineOp::NetCall(op,raw_request)`，只接收两个 uint、返回 uint；128 字节请求按固定布局保存九个参数、value/error 与扩展函数地址。它只执行非阻塞操作，不分配协程、不改变资源状态。`ResolverSymbol(index)` 单参数返回目标 getaddrinfo/freeaddrinfo 的 code 地址，真实外调仍经过既有 FsStart/FsPoll 请求池。两种原语均要求 runtime 注入源身份；LIR verifier 不允许托管 pointer 越过原语边界。源码 manifest、语义/LIR schema 和机器片段版本共同阻止安装旧网络实现。transport 延续该原语，所有 endpoint、队列、timeout、连接候选和报文语义在 Gugu 源函数中完成；本次 RuntimeRaw schema 为46、x64 lowering 为20、目标 import policy 为3。`InstantiateGir` schema 为7，spawn-pack 的冻结记录直接消费 `COROUTINE_PACK_BYTES/ALIGN`，与实际208字节、16字节对齐分配一致，不再复制一个过期的200字节布局。GIR pass 管线完成时统一刷新 world 指纹；编排层直接消费该冻结结果，不对未变化的全部 generic body 再序列化一轮。

泛型名义聚合的声明字段尚未替换实际类型实参，generic GIR 不直接按这些字段展开复制或释放，而使用既有整体描述符动作；具体化后 descriptor 决定 COW/资源叶语义。固定 Vec 迭代快照回归覆盖带引用和标量的泛型结构体按值传递、跨叶页增长、别名修改与旧根保持。

地址结果使用可执行的 `std.vec.Vec`，经 `std.collections` 导出。共享 VecState 持有不可变八路索引页根、长度与层级；按非负 int 的63位上界，最多21层，每次修改复制访问路径，迭代器 O(1) 保存旧根。叶槽为 Option[T]、分支槽为 Option[&VecPage[T]]，全部由现有固定数组/枚举 GC 描述追踪，不在字节数组中隐藏引用，也不新增第二份 Rust 容器运行时。网络地址的解析和格式化均为普通 Gugu 函数；SocketAddr 最长58字节 ASCII 输出在固定缓冲完成，不依赖未物化的通用字符串拼接。

`Vec.extend_from_slice` 在修改集合前检查总长度。空集合直接打包新切片，否则只沿末端尚未填满的子树向下复制，已满的前缀页继续共享，剩余各段复用 `from_slice` 的打包逻辑。新根比旧根高时，按目标层级直接补齐缺少的分支，不需要先给旧根套一串临时页。追加 m 个元素的工作量为 O(m + 树高)。

`SmallVec` 的切片构造复用批量追加。未溢出且总长度不超过内联容量时，直接写入连续的空槽。首次溢出只迁移当前有效的前缀，清空原内联槽，再由 `Vec.extend_from_slice` 打包新元素。`push` 和批量追加共用迁移逻辑；尚未溢出时，迭代器只复制有效前缀，不改变集合的存储方式。

创建 `SmallVec` 的内联快照或首次迁移时，空前缀和单元素直接构造结果。其余情况下，私有游标只读取活动槽组成的前缀，按页收集为 `Vec`。每个活动槽的外层 `Some` 表示该槽已占用，内层值可以是 `None`。收集在清理槽位或返回迭代器之前完成，快照不再借用这些槽。

`SmallVec.resize` 缩短时复用 `truncate`，未迁移且新长度不超过 N 时只填充新增槽。首次超过 N 时保留现有前缀，再由 `Vec.resize` 构造重复页；此后增长和收缩均保留同一堆句柄。

每个 `VecIter` 保存快照根和两个方向各自的当前叶页引用，创建时都指向根。前端从下标 0 开始，每跨过八项才重新从旧根定位；后端第一次读取可能落在不足八项的尾页，需要另记是否已定位，此后只在换页时查找。根本身就是叶页时无需查找。复制游标只复制这些引用和剩余区间；缓存不写入共享的 `VecState`。

`Vec.from_slice` 先按元素个数选择足够的最浅根层级，再按各子页的跨度切分输入，一次构造每个非空页。最右侧不足一页的槽保持 `None`。构造时不重复走 `push` 的路径复制流程，之后仍沿用同一套索引、写入和快照语义。

`IterExt.collect` 对空输入直接构造空 `Vec`，非空时用首个元素初始化一页临时槽。首批元素交给 `Vec.from_slice`，随后按页调用 `extend_from_slice`；未填满的尾页只提交有效前缀。批量写入只改变集合构造过程，不额外轮询上游。

`Vec.truncate` 只复制新旧前缀的分界路径。保留的整页继续共享，删除的整棵子树只在父页断开。若全部保留项都在首个子页中，则去掉多余的根层级；正好保留完整子页时直接复用它。截断到零时以空叶替换当前根。`pop` 先读出末项，再复用截断操作。`SmallVec` 在内联阶段清除被丢弃的槽，溢出后直接截断对应的 Vec。

`Vec.resize` 缩短时复用 `truncate`，只增长一项时复用 `push`。批量增长先为每一层构造一页重复值，满分支中的所有槽指向同一个只读子页；再用前缀截断逻辑裁去新长度之外的部分，把原有整页接回前缀。只有跨越旧长度的页需要逐层合并。新增页数受树高限制，不按填充元素数复制更新路径。后续写入仍只复制目标路径；显式 `clone` 仍按每个逻辑位置调用元素的 `clone`。

`Vec.clone` 在第一次调用元素方法前读出长度、层级和旧根。按页深度优先、同一页内按槽号递增访问，只对实际存在的叶元素调用 `clone`；在新状态中安装独立根。除元素实现自身的开销外，时间与新页数均为线性量级，不再逐项查找并向新 Vec 反复 `push`。

`std.collections` 的 `HashMap` / `HashSet` / `SecureHashMap` / `SecureHashSet` / `BTreeMap` / `BTreeSet` / `SmallMap` 是按名字登记的共享身份 lang item：passing class 为 `IDENTITY`，复制只复制句柄，不产生 `CowSnapshot`。接收者类型为这些集合的 `with_ref` / `for_each_ref` 派发在调用点降为 `ScopedViewBegin ScopedRead`（源是接收者 place）、`Call`、`ScopedViewEnd`，整个调用位于 view 的动态 extent 内；调用的 unwind 边先进入一个只做 `ScopedViewEnd` 的 cleanup landing 块再接外围 cleanup 链，因此正常返回与 panic 展开两条路径都闭合 token，满足 GIR verifier 的配对 / no-suspend 规则与 LIR verifier 的出口无未闭合 guard 规则；`std.mem.with_ref` 等旧钩子继续按名字产生 view。集合的键约束（`Eq + Hash + StableHash`、`Ord + StableOrd`）由 `std/collections/hashmap.gg`、`btreemap.gg` 和 `set.gg` 的 impl 头声明并走普通 trait 求解，缺少 marker 的键类型没有适用方法。内建源单元可以声明预导入名，用户源码不能。runtime 参照模型 `runtime/collections.rs` 固定语义：共享句柄、普通读取返回语义副本、`with_ref` / `for_each_ref` 期间任一别名的写入是 panic、`iter()` O(1) 封存 backing 且第一次修改先分离、Entry 只传递副本；HashMap 类按所选哈希族的键 hash 排列实现序，BTreeMap 类按键全序，SmallMap 在内联阶段按插入序线性查找、溢出后与同族 HashMap 相同。`runtime/hash.rs` 固定 `Hasher` 的语义馈送（定宽标量、带长度前缀的文本/字节），以及默认 FoldHash-fast（进程熵 seed）、SecureHashMap 的 SipHash 1-3（CSPRNG key）与稳定的 XXH3-64 / XXH3-128 三类哈希族；前两者不是持久格式。`frontend/string/fmt.rs` 固定 `Formatter` 的 padding、integral 与结构化 debug 写入，comptime 静态格式化直接复用它。`std.hash.Hasher` 作为普通名义类型累积规范字节流，按构造时的算法选择执行 FoldHash 0.2 的完整 short/long-byte 算法（含 64×64→128 folded multiply）或 SipHash 1-3。标量、TypeId、定长数组、Option、Result 的 Hash 实现来自 std.hash 源码；定长数组用普通的 comptime 长度参数按下标调用元素的 Hash，不读取布局填充。元组的内建静态派发在 mono 实例选择时绑定同模块的 pack 馈送函数，按字段顺序展开成普通调用，再经现有 concrete call 绑定进入 LIR，不增加 Hasher 专用运行时表示或机器操作。可执行集合由 `std/collections.gg` 重导出以下普通 Gugu 模块；`SmallMap[K, V, comptime N]` 的 comptime 值参数仍尚未进入类型形成。

SecureHashMap 复用 HashMap 的持久页树、Entry 与快照迭代器，State 保存未馈送的 Hasher，每次查找或修改按值复制后馈送键；SecureHashSet 在同一安全 Map 上存 unit。安全构造经 `runtime/entropy.gg` 取得独立 128 位 OS 随机密钥：使用现有 BlockingBridge/native_call，把 16 字节 non-moving 临时缓冲区交给 native worker。Linux 的请求号 318 对应 x64 getrandom，在 A64 转换为 syscall 278；Darwin 请求 22 调用 getentropy；Windows 请求 23 调用 BCryptGenRandom，使用系统首选 RNG 标志并直接保留 NTSTATUS，PE 仅在选入的片段引用该符号时加入 bcrypt.dll。Linux 完成短读、Unix 重试 EINTR，其余失败报告 panic，不返回固定 seed。缓冲区在正常返回与 panic 清理时先清零再归还；进程内测试以固定字节、短读、EINTR 和失败脚本覆盖协议，并将 SipHash 输出与 Rust 参照模型比较。

集合 callback 的实际调用点在 GIR 标记 `scoped_callback`；LIR lowering 将每个只读引用实参映射为 `Call.scoped_arguments` 的机器车道，跳过隐藏返回地址、闭包环境与切片长度。完整实例世界验证沿静态调用图检查无挂起，并在 callback、helper、分支合流与递归之间传播 view 来源，拒绝写入、外部存储、返回和跨协程发布；从 view 读取出的普通值副本不携带 view 身份。无法静态证明的动态调用不能接收 view。标记进入规范编码与缓存版本，已缓存的函数不能绕过相同验证。

scoped verifier 在完整 LIR 调用图形成后、优化前和最终 world 检查时执行；SSA 参数按入口 `Mem` 车道之后的真实 ABI 位置映射。借用引用和包含借用的局部存储地址分别传播，栈槽与编译器生成的私有临时对象按字段字节偏移登记，使聚合中的普通值字段不被污染；临时对象一旦含 view，其地址同样不能逃逸。`CowSnapshot` / `ValueTransfer` 的源值复制和 `ResourceAcquire` 的租约复制使用已登记的参数形状；它们不把 view 地址视作可保存的普通引用。helper 返回 view、未知局部槽地址转发和来源无法证明的聚合复制拒绝进入后端。

集合预导入表指向 `std.collections.hashmap` / `std.collections.set` 中的原始类型声明，而不是 `std.collections` 的重导出，因为隐式导入早于 use 解析收集；内建源单元不注入预导入，hashmap 模块显式导入 `std.hash.Hasher`。

Deque、BinaryHeap、LinkedList、BitSet、SmallVec 同样登记为共享身份集合，LinkedList 的 for_each_ref 复用既有 scoped view 钩子。Deque 由逆序前半 Vec 和正序后半 Vec 构成，一端耗尽且另一端至少有两个元素时，先从另一端的快照读出返回项，再平分余项。用两份独立游标反向收集移动段、正向收集保留段，复用 `collect` 的按页填充，不逐项重写索引路径。空队列和单元素队列直接从另一端 pop，不重建两段。迭代器捕获两个持久根：从头先反向消费前段，再正向消费后段；从尾先反向消费后段，再正向消费前段。两个方向共用各段 VecIter 的剩余区间。BinaryHeap 在 Vec 连续下标上维护最大堆，调整仅沿祖先或孩子路径，迭代保留堆数组快照。批量建堆先用 Vec.from_slice 存入所有元素，再从最后一个非叶节点起倒序下沉，子树在父节点之前成堆。下沉与 pop 共用孩子选择逻辑；原位不动的元素无需重复写回。BitSet 把非负 int 按 64 位字打包到 Vec，插入和删除只读取一次目标字。首次插入跨过多个空字时，以 `Vec.resize` 的只读重复页补零，再追加含目标位的字；修改其中一个字只复制其所在的索引路径。快照游标保存剩余成员数和当前字未消费的高位，直接跳过空字，取完最后一个成员即结束，不扫描已清空的尾部。SmallVec 的 State 内含 `[Option[T]; N]` 与可选 Vec，容量溢出时搬入 Vec 并清空内联槽；内联迭代复制至多 N 个元素，溢出后复用 Vec 的 O(1) 快照。Vec.pop 沿持久路径清空末项，保留旧迭代器且不让已删除元素被当前根继续持有。

LinkedList 的 State 保存双向链端点、长度与 view 计数；Node 保存托管前后指针、owner、代际、alive 与 `Option[&T]` 元素载荷。每个节点使用独立受管载荷，使 for_each_ref 能零复制借用 T；安全模式解构 Option[T] 会复制 T，因此不把元素直接放在可选值内。删除断开链接、置 alive=false 并清空载荷引用，stale cursor 只保留身份，不保留已删除元素。跨 list splice 改 owner 并递增代际，同 list 重排不改代际。cursor 持有 owner、节点与形成时代际，验证同时检查三者；短暂地址比较之间没有 safepoint，地址不作为保存的身份。节点和 owner 始终由普通 GC 引用保持存活。创建迭代器时，用私有单向游标读出当前节点值，按页收集为独立的 Vec 快照。对外只返回 VecIter，既不保留节点游标，也不逐元素重写持久索引路径。for_each_ref 直接借用并由 view 计数禁止别名写入。

HashMap 使用八路持久 hash trie：共享 State 保存根、长度、view 计数和初始 Hasher；每个键复制初始 Hasher 后经 `key.hash(&h)`、`finish()` 得到 64 位路径，每层消费三位，最多 22 层。固定数组分支和叶中的链式 collision bucket 都是类型化 GC 引用。完整 hash 相同的键直接在当前叶中以 Eq 区分，不为冲突键展开剩余路径；不同 hash 首次相遇才分叉，并将原有冲突链整体挂入对应子树。插入和删除沿路径只查找一次，用同一份编辑记录传递键、操作与旧值，完成比较和路径复制后再发布新根并更新长度。写操作只复制路径和被修改 bucket 的前缀，未命中的删除复用原根；删除最后一个子项才清空分支。普通 HashMap 的 DEFAULT_SEED 固定为 0，这不是随机化或 HashDoS 防御；安全集合使用独立的系统随机密钥，不能依赖两类集合的具体 hash 值或遍历序。

BTreeMap 使用持久 AVL 树：节点保存 K/V、左右子树与高度，插入和删除沿路径复制，用单旋转或双旋转维持高度差不超过一；两子树删除用右子树最小键替换。比较只依赖 Ord 的关系运算，不额外要求 Eq。普通查询和修改都是 O(log len) 次比较。两种 Map 的 iter 都 O(1) 捕获当前根，next 使用持久 frame 栈延迟遍历，已有迭代器不读取共享 State 的新根；AVL 遍历及直接 for_each_ref 都是中序升序。HashSet / BTreeSet 以对应 Map[T, ()] 实现，迭代器去掉 unit value。

泛型 Eq / Ord 操作符保留 trait dispatch 到 mono，用户键的比较不能退回聚合存储位比较；`!=` 对 eq 结果取反，Ord 运算符对 cmp 的 int 结果与零比较。具体内建 Eq / Ord protocol 与直接 Compare 共用 LIR 的类型定向比较：标量走数值比较，string 走 StringCompare，聚合按 concrete 字段偏移递归读取并在首个不等字段短路；数组用索引循环，不按长度展开代码。枚举先比较 tag，同变体才读取活动载荷，避免读取未初始化的其它变体。零大小值比较相等；不能把聚合的 ABI 车道或间接 ABI 地址当作比较值。纯比较 protocol 不保留 unwind 后继。模式的多字段测试按字段顺序连接成功边，任一字段失败都进入同一个失败分支。

标量、`Option` 与定长数组的 `Default` 由 `std.mem` 中的普通实现提供。数组复用完整初始化循环，按元素类型选择 `Default::default()`，保留用户实现的副作用和已初始化前缀的清理；不把默认构造当作按位清零或重复首元素。

包含用户元素的聚合 Ord 通过 `std.mem` 的普通实现完成：Option、Result 与数组声明泛型 impl，元组的内建派发在 mono 绑定 `cmp_tuple`，异构循环逐字段调用 Ord。元素的自定义比较因此保留普通调用、展开与副作用语义，不进入按存储布局递归的纯比较 protocol。

聚合 `Print` / `Debug` 复用 `std.fmt` 的结构化 builder。Option 与 Result 通过普通标准库 impl 选择；元组与定长数组在 mono 中分别绑定 `std/fmt.gg` 的 `format_tuple` 参数包函数和 `format_array` const 泛型函数，从已检查签名绑定类型及长度，沿现有 concrete call 进入 LIR。数组按索引循环，不按长度展开格式化代码。数组与元组约束递归检查字段的 Debug 实现，异构参数包的 trait 约束在调用处逐元素检查，避免把缺少格式实现的用户类型推迟到 mono 或 concrete lowering 才报错。

Map 的 with_ref / for_each_ref 在共享 State 增加 view 计数并用 defer 在退出时减少；insert / remove / update 和 Entry 操作先检查该计数，所以别名写入和无效果的写调用也会 panic。Entry 只保存共享 Map 句柄和键，每次访问重新查询当前根，不保存易失效的节点地址。执行测试使用生产 LIR 的进程内解释器，view 标记由生产 verifier 检查，解释器在 Runtime(Panic) 边界报告 payload；该测试钩子不模拟完整 panic 展开。

管线为 `BuildGenericGir` → `mono` → `late` → `attach_fragments` → `WholeProgramAnalysis`（schema 7，`analysis_semantics_revision = 9`）→ `EscapeAndPlacement`（query **29**，schema 5，域 `gugu-escape-placement-v1`）→ `PublicFunctionSummary`。placement 只记录、不改写 CFG。分析使用放置前的 GIR 指纹，避免循环。`GirWorldV1` schema **7** 携带 `PlacementWorldV1`；world 指纹域为 `gugu-gir-world-v3`。分析预算耗尽按 body 判定：只有至少一个实例的自身 SCC 或可达 callee SCC 耗尽预算的 owner（`AnalysisWorldV1.exhausted_owners`）整体按 unknown 放置，与耗尽分量没有调用关系的 body 不受影响，因此用户程序的分析负担不会改变不调用用户代码的内建 body 的 placement。未逃逸槽为 Stack；`address_taken` 且引用导出时按 publish / foreign / 其它分别选 SharedHeap / Pinned / LocalHeap。含 resource passing 的分配保持 Resource placement，不进入 TurnRegion。OS 句柄与租约计数保存在独立、稳定的控制页；语言值载体可以由 GC 分配和搬迁，并以 `CONTROL_HAS_RESOURCE_INSTANCE` 标记。搬迁仅转移标记，不增减租约；未搬迁的 nursery 死对象及 major 死对象回收前执行 descriptor 驱动的资源释放。聚合字段中的引用参加逃逸传播，避免返回的链节点仍落在栈上；unknown / alias / foreign / escape / publish 按相应 managed 规则选择。分配点无私有证明不得选 `TurnRegion`；`TurnRegion` 要求 `Proved` 且无 UNKNOWN|PUBLISH|FOREIGN|RESOURCE|ALIAS。纯位 `ValueAction` 不进入分析 heap/alias，以免破坏范围证明。

`Spawn` 的实参与可调用值按逃逸处理。`Ref`、数组转切片及直接数组切片共用 `borrowed_place` 判定，既为逃逸分析提供反向引用边，也在 LIR 存储准备时保留实际取址的槽。再次切片和 `&[T; N]` 到 `&[T]` 的转换只转发 backing 的引用，不保活临时切片头或指针。普通聚合的字段写入需要可寻址的暂存槽，但不会使暂存槽本身逃逸；即使按值聚合中的引用被导出，也只为被借用的源槽延长寿命。承载已导出租约的资源聚合仍须保留 Resource placement，不能在函数退出时按栈资源释放。`CHANNEL_SEND` 在跨引用边时使原槽逃逸，不妨碍按值闭包的 region 移交；`try_send` 没有挂起出口供移交，按载荷可被队列保留处理。

placement schema 2 在分配点之外新增 region 计划：CFG 去掉直接挂起（`Suspend`、`SelectCommit { suspend }`）与出口（`Panic`/`Return`/`ResumePanic`/`Abort`/`Unreachable`）后按连通段分段，每段至多一个 region 计划，记录该段的分配点、声明 export summary、出口列表与哪些出口整体移交所有权（`RegionExit.transfer`）。可调用边界不是 region 出口：调用的 callee 只在调用者下一次直接挂起或出口前返回，期间调用者不会 reset。分配点必须支配段的每个出口；出口处终结符读取的、能追溯到分配点的局部必须全部是 send 值，且任何可达局部都不得在出口之后仍 live，否则该段不得选 `TurnRegion`。被 channel send 读取的值带 `CHANNEL_SEND` 位而不是 `PUBLISH|ESCAPE`：只有「sender 之后不再使用」才留下 region 并标记移交，否则退回 `SharedHeap`。带环境的闭包才产生环境分配点；无捕获的函数项引用不分配。`ImagePlan` 增加 `placement-count`、`turn-region-count`、`local-heap-count`、`shared-heap-count`、`placement-fingerprint`，以及 TurnRegion 契约的 `turn-region-sites`、`turn-region-publish-sites`、`turn-region-reset-sites`、`turn-region-promote-sites`、`turn-region-transfer-sites`、`turn-region-capacity-class-count`、`turn-region-object-limit`、`turn-region-max-bytes`、`turn-region-total-bytes`、`turn-region-contract-fingerprint`、`turn-region-demand`。`-Zdump-gir` 打印 ValueAction / ResourceAction / CowSnapshot 与 placement 表。堆装箱改写与 monomorphic GIR 替换尚未物化。

### generic 与 monomorphic GIR

结构化比较的 equality 路径递归调用标量 `Eq`，不从排序结果为零推导相等。ordering 路径使用 -1 / 0 / 1 / 2 分别表示小于、相等、大于和无序；浮点 NaN 产生无序并沿数组与字段比较传播，不继续比较后续字段。最终直接序谓词在无序时均为 false。字符串与枚举 tag 的排序结果归一为 -1 / 0 / 1，不能与无序码混淆。

具体 GIR 的类型编号只在本体内有效。内联前用稳定类型 key 映射 callee 的局部、常量和动作 descriptor 到 caller 的类型表；缺少所需类型时保留调用，不把局部编号直接复制到另一函数。各阶段版本以本章的共同表示规则与各阶段定义为准。具体类型描述符保留 `transparent` 以区别 Win64 的透明浮点与普通整数聚合，并保留 `packed` 以正确计算 C 聚合的成员自然对齐。`Call.foreign_arguments` 保留原始参数的车道范围、字节大小、对齐与 MEMORY 分类；x64 lowering revision 为 25、allocation revision 为 11、metadata revision 为 4，A64 encoder revision 为 6。调用先保存全部 outgoing 栈参数，再执行寄存器并行拷贝，防止栈参数的源寄存器被较早的参数落位覆盖。C 按值临时副本和隐藏返回区地址保留 `Stack` provenance；verifier 仅在 `by_value` / `sret` 登记位置接受这种内部地址，用户传入的 managed/stack pointer 仍不能直接跨外部边界。两类 bridge 的参数包与 spill 槽都登记精确根，fixup 的 high-relative 深度不登记为根。并行拷贝删除包括栈槽在内的自拷贝；组内存在内存到内存搬运时，环值保存到 frame scratch，不能与中转所用 r11 重叠。

`Call.foreign_signature` 在所有目标上保留源 C 参数（含零大小项但不含隐藏 sret/callee 车道）和返回值的大小、对齐、整数符号性、标量/聚合类别，以及 1–4 个同质浮点成员的位宽和字段偏移。嵌套数组/结构递归展开；union 取同一浮点基类型的最大成员，不把重叠字段重复计数；透明包装按唯一非零字段分类。具体 GIR 的 `c_repr` 保留整数 repr 枚举的符号性和 union 身份，不能从已展平车道反推这些属性。该元数据进入正常规范序列化和指纹，不因目标跳过。C 导出也使用同一描述。`variadic` 是可选的原始固定参数个数而非车道编号；前端仍拒绝 C 可变参数。managed/runtime 调用不携带 C 描述；其它外调缺失描述、形状错误或参数组大小/对齐不符由 verifier 拒绝。

generic GIR 允许 `TyId` 和 `ConstId` 中引用 owner 的泛型参数，也允许
`Operand::Function` 保存尚未替换的 `MonoCandidate`。它必须已经固定 trait/impl 选择规则；
选择中剩余的参数只作为规范化 substitution 的输入。经过前端验证的 `LateConstRef` 可以
保留，但其类型、静态 callee 闭包和可达边已经固定。

单态化为每个 [`MonoKey`](monomorphization-cache.md#mono-instance) 创建独立 body，并完成：

- 所有类型、早期常量和关联类型替换；
- 布局、字段偏移、enum 表示和调用签名确定；
- 静态分派调用变成具体实例，`dyn` 调用保留明确 vtable 槽；
- `ValueAction` 和 `ResourceAction` 绑定具体描述符/glue；
- 每个 `LateConstRef` 都能在冻结后的 late 结果表中唯一解析；
- 不可实例化、无限递归或仍含参数的 body 报编译错误。

除异构包循环的静态展开外，具体实例沿用同一 `GirBody` 操作树，类型索引绑定到实例专属的具体布局表，调用位点绑定到闭合实例键或明确的动态槽。表内保存字节大小、对齐、字段偏移、传递类别与稳定类型身份；布局必须复用类型形成器，不能在 LIR 中另算一套布局。早期常量消费既有求值结果，late 引用消费冻结结果表，二者都不能在低层重新执行用户代码。

异构包 `for` 在 HIR 中保留已检查的循环模板，迭代绑定使用独立的隐藏元素类型参数并继承包的约束。generic GIR 使用保守的 `PackFor` 标记；实例闭合与具体 GIR 构造共享同一展开器，按包元组的元素顺序复制循环体、局部槽、清理计划和派发记录，替换元素类型后再收集普通调用边。空包展开为空块；`return` 仍指向当前函数。具体 GIR 必须消除所有 `PackFor`，残留到 LIR 是 invariant 错误，不存在运行时异构迭代器或格式化专用派发。

调用位点必须与被调者签名逐参对齐。变参调用按 `VariadicCall.storage` 的固定长度只打包用户提供的尾部实参，保留其后的隐藏调用位置参数。实例闭合时将该存储类型加入冻结表，即使它没有独立的 HIR 局部或表达式。齐次尾部先构造普通 `[T; N]` 聚合，再经 `ArrayToSlice` 借用为 `&[T]`，复用数组的逃逸、根追踪及元素传递规则；异构包构造 `Tuple` 聚合。没有函数定义的内建 trait 方法（如 `Clone::clone`）按派发成员名展开为对应语义动作，不产生调用。`union` 构造使用 `Union { ty, field }`，只初始化指定字段，其余字节保持未初始化。

## GIR 固定 pass 管线

monomorphic GIR 必须按以下顺序处理；pass 可以在没有匹配机会时为空操作，但不能交换会改变不变量的阶段：

1. `SubstituteAndNormalize`：完成 substitution、投影规范化和布局查询；
2. `ElaboratePatternsAndCleanup`：完成 decision DAG、cleanup 与确定初始化边；
3. `ElaborateValueAndResourceActions`：展开语义复制、COW、resource 和 pin 动作；
4. `LowerConcurrency`：把 `async`、channel、`select`、等待和取消变成 GIR/runtime原语，并为 runtime lock成功 edge建立结构化 `NoSafepointRegion`；
5. `Inline`：按下述固定成本模型内联直接调用；
6. `SimplifyCfg`：删除不可达 block、合并单前驱/单后继 block、折叠常量分支；消费 late 值时把 late 结果指纹登记为 pass 输入；
7. `SparseConditionalConstants`：传播常量与不可达边；消费 late 值时遵循相同登记规则；
8. `CopyPropagationAndGvn`：传播无副作用 copy，并对纯 rvalue 做全局值编号；
9. `BoundsCheckElimination`：用支配关系、范围与循环归纳变量消除已证明检查；
10. `EscapeAndPlacement`：决定 stack、`TurnRegion`、LocalHeap、SharedHeap、pinned storage、arena 和闭包环境位置，生成 export、representation、owner 和 lease 摘要；
11. `CowAndResourceElision`：只删除被数据流证明不可观察的封存、租约和复制；调用终结符的读取集合同时包含函数值和实参，保留泛型回调字段及其捕获环境的物化；块入口活跃集合按 `(后继活跃 ∪ 终结符读取) - 块内定义 ∪ 向上暴露读取` 计算，块内先读后写的 COW 槽仍依赖前驱写入，不能删除循环条件分支中的赋值；该修正进入 GIR 管线 revision 6；
12. `InsertWriteBarriers`：为所有可能的 heap 引用写入生成屏障并删除已证明的新对象初始化屏障；
13. `MarkMandatoryStatepointsAndStackChecks`：标记真正发布 context 的 statepoint和抽象函数栈检查，不放置预算化 loop poll；
14. `LowerLayoutAndAbi`：把聚合、枚举、调用和返回映射为具体字节布局；
15. `BuildLirSsa`：构造 LIR、block 参数和 memory SSA；把剩余 `LateConstRef` 物化为当前 late 结果，直接 `TypeId` 值仍使用稳定类型 metadata relocation。

内联成本先按单态化 GIR 计算：普通 statement 为 1，分支为 2，直接调用为 5，分配为 8，可能 suspend 的操作为 32。compiler intrinsic 和不产生独立机器 frame 的 glue 在启发式前强制展开。当前 speed 档候选上限为 32，size 档上限为 5。递归 SCC、普通 `ForeignBridge`、`ForeignBridge[DirtyCpu]`、`ForeignLeaf`、naked、含 `Suspend` 或无法复制 cleanup 区域的 body从不成为候选；两种 bridge 和 leaf 外调都只能作为调用边界 lowering，不能把 native 函数体内联进 GIR。

候选必须同时满足当前 `TargetDescriptor` 的 `BackendCostProfile`：按 hot/cold code size估算不能越过 caller的 `inline_hot_bytes` / `inline_cold_bytes`，并预留 caller的 frame、poll、stack-map和 spill预算；profile的 I-cache/code-size权重用于拒绝会扩大冷代码或热点 footprint的候选。没有 profile时使用已验证 baseline，但不能以固定 GIR statement cost 宣称适配任一 CPU。

每个 caller的增长预算由 profile的 code-size budget与 `max(original_cost * 20 / 100, 256)` 两者共同限制。只对 pass 开始时存在的调用点按 source scope、block ID、statement index和 callee `MonoKey` 排序遍历；候选展开后预计累计增长不超过全部预算才内联，否则保留。新暴露调用点留给其 callee自身已经缓存的优化 body，不在本 caller重复开第二轮，保证管线终止且并行编译不改变结果。

`MarkMandatoryStatepointsAndStackChecks` 只标记真正可能发布/挂起 context 的位置：显式 `safepoint_poll`/`yield`、park/suspend、普通/dirty `ForeignBridge`交接、stack growth、allocation/refill slow path、runtime lock acquire的 contention edge和其它直接进入 GC/runtime scheduler的 slow path。每个可能在被调方 entry `StackCheck` 进入 slow path的 managed call仍必须保留 caller `CallReturn` map，但调用点本身不读取 poll word。函数 prologue先保留抽象 `StackCheck`；只有 legalized LIR最终分类为 `PollFreeLeaf` 时才能删除。marker包围的 runtime临界区禁止插入 statepoint；循环、长直线路径和无检查 leaf调用所需的额外 poll统一在全部 loop transformation完成后由 LIR预算 pass放置，GIR optimizer不得固定逐 backedge策略。

#### 管线实现边界

步骤 1–4 在 generic GIR 构造、`ScopedView`/`NoSafepointRegion` 展开与值传递 lowering 中完成；步骤 10 由 `EscapeAndPlacement` 完成；步骤 12–15 在 GIR→LIR lowering 中完成。步骤 5–9、11 由 `gir::pass` 的固定管线驱动，顺序固定为 `Inline`、`SimplifyCfg`、`SparseConditionalConstants`、`CopyPropagationAndGvn`、`BoundsCheckElimination`、`CowAndResourceElision`，禁止运行时重排；每跑一个 pass 立即运行 `ConcreteBody` 与 GIR verifier，失败为 `E0055`。局部集合（活跃性、读取集合、块内定义集合）用稠密 `LocalId` 位图 `LocalSet` 表示：插入/查询是常数次位运算，并集/差集/比较按 `u64` 字批量处理，不逐元素分配树节点。管线 revision 与 pass 名单进入前端 action key，`-Zdump-gir` 头部打印 `gir-passes`、`inline-count` 与 `checks-elided`。当前 `Inline` 只展开「无参数、无 cleanup、单出口、语句为纯标量赋值」的直接调用；参数传递、投影与跨体作用域复制仍保留为调用，完整展开由后端阶段的内联器承担。`BoundsCheckElimination` 只在 `AnalysisWorldV1.proofs` 为 `Proved` 时把检查分支改为不可达并交给 `SimplifyCfg` 删除。

当前具体体仍通过 generic GIR 的语句编号查询分配点，通过块编号查询 region 出口。`gir::pass` 在接受一次编辑前，按 `Editor::finish` 的压紧顺序核对分配语句的原始下标和出口块的位置。只要任一已记录位置会被替换、移动或删除，就保留该轮编辑前的具体体，也不累计这次编辑的优化次数；其余编辑仍走正常校验和指纹更新。GIR 管线 revision 为 10。

## LIR

### dyn 擦除与 vtable shim

vtable 的前 8 byte 是类型头：前 4 byte 保存冻结类型表中的具体 `TypeId`，后 4 byte 为零；方法槽从偏移 8 开始。`Any::type_of` 不占方法槽：具体 GIR 按闭合的 `Self` 选择 `TypeOf` 协议。含 `Any` 的动态接口读取类型头，其他类型（包括不含 `Any` 的其他接口）按静态类型键取冻结编号。LIR 建块与指令选择共享直接展开协议的判定，既不产生间接调用也不保留虚假的 unwind 边。`is`、`downcast`、`downcast_copy` 在 LIR 直接读取类型头并与目标 `TypeId` 比较，引用接收者先解引用至胖对。成功恢复构造 `Some`（变体 0），失败构造 `None`（变体 1），与 `Option` 的规范变体顺序一致；引用恢复用零偏移 `PtrOffset` 从载荷基址派生 interior root，复制恢复先取得资源 lease，再执行既有 COW 封存或位复制。只有成功写入的载荷登记 GC 根。`downcast_copy` 的泛型效果包含写入、COW 封存与可能分配，堆事实必须失效；`is` 与借用恢复不使这些事实失效。单态化需求收集登记复制恢复的 `resource_acquire` 与 `cow_snapshot` 源入口，具体 LIR 根据载荷的 passing 类别消除不需要的动作。该路径没有未实现的 runtime 反射 glue。

`Rvalue::DynErase` 不调用 runtime 擦除入口。LIR 直接按源类型 descriptor 在 LocalHeap 分配载荷对象，把已经按语言复制语义形成的源值移入该对象，再把数据指针和 `Symbol::Vtable { interface, concrete }` 的 metadata 指针写入 16 byte 胖对；fat pair 仍是 `(0, GcHeap)`、`(8, Metadata)` 两条 ABI lane。mono vtable root 记录接口键、具体类型、`dyn` 类型键以及按 trait 槽顺序解析出的具体方法实例，冻结 `TypeUniverse` 后同一组合必须解析到同一方法表。

函数体物化后为每个 vtable 方法生成 checked LIR shim，实例键由接口、具体类型与目标方法共同哈希。`self: &Self` shim 的签名与目标一致：它从 dyn 对象引用的字 0 取出载荷指针并调用目标。按值 `self` 的动态调用以胖对两条 lane 入栈；在载荷无 COW/resource 动作且直接 ABI 不超过 16 byte 时，shim 重新从载荷读取接收者车道并调用目标。其它按值 receiver 需要完整语义复制或间接 ABI 物化，当前必须在编译期拒绝，不能把 dyn data/vtable lane 错传给具体方法。后端把 shim 地址写进编译期 vtable blob；x64 与 A64 都不得再引用不存在的 `dynamic_erase` runtime glue。

### SSA 与 block 参数

LIR 中每个普通值只定义一次。控制流合流使用 block 参数，不使用单独的 phi 指令：每条前驱边必须按目标 block 参数顺序提供实参。block 参数 0 若存在，固定为 memory token；其余参数按来源 `LocalId`、字段偏移和定义 block 顺序排序。

构造器与 CFG 重写器新建非入口普通 block 参数时均使用 `Origin::Merge`，`Mem` 参数仍用 `Origin::None`。preheader 与 strip mining 新增的循环转发块因此保留前驱实参的栈槽来源，验证器沿合流边追溯别名与寿命，不能把转发本身当作来源终点；复制已有定义仍保留并重映射原来源。LIR pipeline revision 9 使旧的优化结果失效。

```text
LirBody {
    owner,
    target,
    values: IndexVec<ValueId, ValueData>,
    blocks: IndexVec<LirBlockId, LirBlock>,
    stack_slots: IndexVec<StackSlotId, StackSlot>,
    barrier_permits: IndexVec<BarrierPermitId, BarrierPermitData>,
    safepoints: IndexVec<SafepointId, SafepointData>,
    poll_summary: PollSummary,
    poll_interface: PollInterface,
    no_safepoint_regions: IndexVec<NoSafepointRegionId, NoSafepointReason>,
    source_scopes,
}

```
`BarrierPermitData { region: NoSafepointRegionId, max_shades: u32, max_card_marks: u32 }` 是稠密的 compile-time证明：`BarrierReserve { permit }` 在 region外保证 processor barrier buffer至少剩余 `max_shades` 个 shade slot与 `max_card_marks` 个 distinct card 键额度，匹配的 `GcWriteBarrierReserved { permit }` 只消费该额度。结构 verifier 按 region 窗口重算静态消费上界并要求 permit 额度与之一致：每处 `GcWriteBarrier | GcWriteBarrierReserved` 消费两个 shade slot，每处首次出现的不同写入地址消费一个 card-mark slot。permit不进入 SSA value、register allocation、stack map或机器 ABI。

`ValueData` 保存一个定义位置、一个 `LirType` 和 GC provenance。使用链在构造后生成紧凑的 offset/count 表；优化 pass 更新定义/操作数后统一重建，不维护每个 value 的堆分配链表。

常量同样必须在机器执行顺序上先定义后使用；不能因其无副作用而豁免块内支配检查。优化 pass 在入口暂存的新常量由 `Editor::finish` 统一移到入口 `StackCheck` 之后、其它计算之前，既保持 pass 内 `InstRef` 稳定，也避免覆盖尚未落位的 ABI 入参。原指令身份保持不变，槽寿命与逐根初始化事件按原始锚点重映射。固定优化策略的 pipeline revision 为 2，旧策略缓存不得复用。

### 类型与 provenance

LIR 只允许以下机器值类型：

- `I8`、`I16`、`I32`、`I64`；
- `F32`、`F64`；
- `V128(lane)`，其中 lane只能是 `I8`、`I16`、`I32`、`I64`、`F32` 或 `F64`，lane数由128 bit总宽度唯一确定；
- `Ptr`；
- `Flags`，只在同一 block 内连接比较和条件分支；
- `Mem`，表示 memory SSA token；
- `Void`，只用于无普通结果的指令声明。

`i128`/`u128` 在进入 LIR 时拆为低、高两个 `I64`；聚合拆为按 ABI 分类的标量 tuple 或放入 stack slot。ZST 不产生普通 value。`Ptr` 的 provenance 固定为 `GcHeap`、`GcInterior`、`Stack`、`Raw`、`Code`、`Metadata` 或 `Foreign`；优化器不得把 `Raw`/整数推断成可追踪 GC 根。`Ptr` 到 `Ptr` 的 `PointerCast` 只能保持原 provenance 或降级为 `Raw`；源码里 `unsafe` 块内的 `(&T)(p)` 使用显式 `RawToReference` 转换，verifier 只接受 `Raw` 来源并保留基址来源。`SymbolAddr` 除实例、global 与类型身份外还解析 type section：`TypeRecords` 给出按稠密 `TypeId` 排列的固定 80 字节记录，`TypeNames` 给出 name pool 基址，供 `TypeId.name()` 在运行期取规范名。`std.fmt` 中 `TypeId` 的 `Print` / `Debug` 与普通源码共用这条取名路径，再交给 `Formatter.pad`；不把稠密下标当整数格式化。`V128` 只由 loop vectorizer在函数内部生成，不得含 `Ptr` lane、进入函数 ABI或跨 `Call`/`ForeignCall` 传参返回；它始终是 non-root，不能用于隐藏 managed pointer。

### memory SSA

每个可能读写内存、分配、调用、原子、volatile、屏障或 safepoint 的操作都消费一个 `Mem` 并产生一个新的 `Mem`。纯算术、地址计算和已证明无读取的常量不消费 memory。合流 block 用 `Mem` block 参数合并各前驱 token。

SSA 构造只提升无需地址的机器标量；其余值保存于具有具体布局的 storage，`i128/u128` 的普通运算输入输出仍拆成两个 `I64`。地址可逃出当前 frame 的语言槽必须使用 managed storage，不能通过把栈指针改标为 `Raw` 来规避寿命检查。栈槽寿命是随控制流验证的编译器 metadata，不生成机器指令。

memory token 只编码顺序，不占机器寄存器。每个普通 memory op 还携带 `AliasClass`：`Stack(StackSlotId)`、`FreshHeap(AllocId)`、`Global(StableDefKey)`、`ThreadLocal(StableDefKey)`、`Heap`、`Foreign`、`Atomic` 或 `Volatile`。不同 stack slot、不同尚未发布 fresh allocation、布局不重叠的不同 global以及不同 TLS定义互不 alias；pointer经未知 call/store/block-parameter merge/整数转换后降为 `Heap` 或 `Foreign`。只有上述封闭规则证明 class不相交时才重排普通 load/store；atomic、volatile、`ForeignCall`（包括 leaf 的外部内存效应）、safepoint 和 runtime barrier 是任何 class 都不可跨越的 effect fence。

### 指令集合

LIR 指令按封闭类别组织：

- 常量与地址：`IConst`、`FConst`、`SymbolAddr`、`StackAddr`、`PtrOffset`；
- 整数：加减乘、带进位加减、除余、按位、移位、扩展、截断和比较；
- 浮点：加减乘除、取负、比较、整数转换和位转换；
- 向量：`VSplat`、`VLoad`、`VStore`、逐 lane算术/按位/比较、`VShuffle`、`VExtractLane`、`VInsertLane` 和 wrapping整数 `VReduceAdd`；只有 target descriptor具有基线 lowering且 cost model判定有收益时才能生成；
- 控制辅助：`Select`、`TrapIf`；
- 内存：`Load`、`Store`、`Memcpy`、`Memmove`、`Memset`；
- 并发：`AtomicLoad`、`AtomicStore`、`AtomicRmw`、`CompareExchange`、`Fence`；
- runtime：`GcAlloc`、`RegionAlloc`、`RegionPublish`、`RegionReset`、`PromoteManaged`、`MarkTicketBatch`、`EdgeDeltaBatch`、`ResolveSharedHandle`、`SharedAccessBegin`、`SharedAccessEnd`、`ForwardSharedHandle`、`DecodeCompressedRef`、`BarrierReserve { permit: BarrierPermitId }`、`GcWriteBarrier`、`GcWriteBarrierReserved { permit: BarrierPermitId }`、`ScopedViewBegin { mode, token }`、`ScopedViewEnd { token }`、`SafepointPoll { interval: NonZeroU32 }`、`StackCheck`、`NoSafepointBegin`、`NoSafepointEnd`、`CoroutineSwitch`、`Park`、`Ready`、`Format`（按前端格式计划渲染 `(value, descriptor)` 对）、`Concat`（两组 `(data, len)` 拼成新 `string`）、`PlatformCall(op)`（平台范围操作，operand 是整数/布尔标量，结果按操作的 ABI lane 返回）；`BarrierPermitId`和scoped view token只存在于 compiler/runtime metadata，不占 machine value/register；显式 poll和 counted-loop外层 poll的 interval固定为1，无法构造 counted outer chunk的循环路径才使用大于1的计算 interval；
- 调用：`Call`、`ForeignCall`；`ForeignCall` 的 mode 必须是普通 `ForeignBridge`、`ForeignBridge[DirtyCpu]` 或 `ForeignLeaf`。
- 已解析汇编：`InlineAsm` 只保存前端验证过的封闭汇编计划、输入输出约束与 effect；不接受待解析模板文本。
- 诊断插桩：`CoverageCounter`。

`CompareExchange` 的机器结果固定为原值与 `I8` 成功标志；语言元组的 ABI 可能把窄原值与 `bool` 合并进一个分量，因此先按字段布局物化，再按元组 ABI 读取。进程内 LIR 解释器以相同位宽验证 load、store、exchange、按位读改写与 CAS 的值语义；CAS 失败保留原槽并返回实际值。解释器顺序执行 fence，不用于证明跨线程内存序。

向量与带进位操作的语义固定如下，`x86_64-v1` 基线实现必须给出同一结果：

- `VCompare` 是有序比较：任一操作数是 NaN 时 `Eq`/`Lt`/`Le`/`Gt`/`Ge` 的 lane 全为 0、`Ne` 的 lane 全为 1。SSE 的 `cmpps`/`cmppd` 谓词必须取「无序为假」的形式，`Ge`/`Gt` 用交换操作数的 `LE`/`LT` 谓词实现，不能使用 `NLT`/`NLE` 的「无序为真」谓词；
- `VReduceAdd` 是 64 位有符号求和：每个 lane 先按 lane 宽度符号扩展到 64 位，再以 64 位环绕相加。32 位 lane 的 4 项和最多 34 位，实现必须 64 位累加，不能用 32 位累加后再扩宽；
- `VExtractLane`/`VInsertLane` 只改动目标 lane：插入保留其它 lane 的原有位，插入值按 lane 宽度截断；
- `AddCarry`/`SubBorrow` 的第三操作数是 0/1 值的进位输入：`sum = left + right + carry_in (mod 2^64)`，进位出是两次加法（减法）进位（借位）的或。第二段必须用 `add`/`sub`，不能用 `adc`/`sbb`，后者会把上一段的 CF 再加一次。
- 128 位乘法将两个低字按无符号数相乘。`MulWide` 依次返回低字和高字；再将两个交叉乘积的低字加到高字上，丢弃其余进位。该规则对 `i128` 和 `u128` 相同。
- 128 位除余在数值 lowering 中使用固定 128 轮二进制长除，循环状态是两字商/剩余被除数、两字余数和轮数，均为普通 SSA block 参数。余数左移的第 129 位参与减除数判定；有符号运算先按符号掩码取无符号绝对值，再恢复商或余数的符号，因而最小值与 `MIN / -1` 不需要额外溢出路径。除零仍由 GIR 的原有检查处理，循环沿现有 poll 和后端整数操作路径，不调用未定义 runtime glue。
- 128 位移位用移位量的低 6 位在各字内移动，第 6 位选择是否跨字；更高位不参与选择。负数检查仍在截取低位前完成。

### 内存 owner lowering {#memory-owner-lowering}

`EscapeAndPlacement` 的 managed placement、`RuntimeRaw`、`Resource` 和 `Foreign` 分类还决定 storage domain、size class、owner policy、representation tag、是否可在 local fast path 完成以及 return kind。`Managed::TurnRegion` 只有在闭世界摘要证明当前 coroutine turn 私有、无外部 alias、无 ResourceCell lease 且不需要 FFI 地址时才能选择；analysis 为 `unknown` 时必须选择 LocalHeap 或 SharedHeap 等能够保留原语义的路径。compiler 只为 `Managed` 产生 GC/region operation，不产生用户级 free；raw/resource 的回收由 runtime operation 和稳定 descriptor 完成。

`Managed::TurnRegion` 的 `RegionPublish` 必须在 region descriptor 上登记 export summary、generation、transfer lease 和 receiver；如果 sender 仍需使用语义值，lowering 必须选择 `PromoteManaged` 或语义复制，不能发布 ownership transfer。`Managed::SharedHeap` 的引用必须通过 `ResolveSharedHandle` 建立 access guard；guard/pin 结束前旧 payload 不能复用。compressed reference 只在 cage profile 中由 `DecodeCompressedRef` 产生，FFI 前必须 resolve+pin。

`Managed::SharedHeap` 的实际 lowering 固定为 `GcAlloc { placement: SharedHeap }` 紧跟唯一一次 `ResolveSharedHandle`：fresh `GcHeap` 值没有别的 use，解析结果是可发布、可跨 owner 传递的 stable handle，它保存在 Heap storage 里而不是当作地址。字段访问由同一 lowering helper 包住 `SharedAccessBegin`、全部 `PtrOffset`/`Load`/`Store` 与 `SharedAccessEnd`：Begin 接收 `Ptr/SharedHandle` 并返回 `Ptr/GcHeap` payload，End 接收同一个 handle；guard 内的派生地址保持普通 managed 地址来源，稳定 handle 禁止偏移，managed 字段写入产生绑定同一 token 并携带字段地址/旧值/新值的 `SharedFieldBarrier`，聚合读取在 End 之前物化到栈副本，`Deref`、引用字段穿透与 managed 聚合整块复制在 shared payload 上被拒绝而不是退化成 direct pointer。Placement 为 `SharedHeap` 的闭包环境每个捕获槽保存稳定 cell handle；来源尚未共享时在构造点提升成同一共享 cell，父函数与闭包共同通过访问租约读写。环境 descriptor 登记 handle 根，闭包入口读取捕获也在环境 guard 内完成；闭包本体与调用点的 environment lane 都由 placement 分配点表决定，同一闭包本体不得同时由 shared 与 local 环境实例化。`lir::shared_heap_demand()` 在同一遍扫描里推导分配/解析/guard/forward/屏障站点与 payload 上界，`alloc_sites == resolve_sites == handle_slots`、`access_begin_sites == access_end_sites`、`payload_copy_sites == forward_sites` 由 `SharedHeapDemand::verify` 强制。

LocalHeap 的本地 direct store 使用 hybrid barrier；跨 owner/block store 还生成 owner-local edge summary 和 `EdgeDeltaBatch`。`MarkTicketBatch`、`EdgeDeltaBatch`、`RegionPublish`、`ForwardSharedHandle` 的消息只能携带 stable descriptor、handle/index、generation、epoch、credit 和 integrity，verifier 必须拒绝 managed pointer payload。

cage profile 开启时，非 shared、LocalHeap 且非 large 的闭包环境以压缩字保存 capture 槽。压缩判定与共享判定使用同一次世界扫描并按闭包定义单态：所有创建点的环境分配必须落在 LocalHeap（TurnRegion、Pinned、Shared 车道都不压缩），每个捕获源 cell 必须能驻留 cage（placement 为 Stack/LocalHeap 且 footprint 不超过单个 block，泛型实例逐实例核对），环境对象自身 footprint 也不超过单个 block；任一条件不满足时整个闭包定义退回 full-pointer 槽。构造侧没有 `EncodeCompressedRef` op：压缩字由现有整数域 op 拼出（`PointerToInt` → `And offset` / `Or generation<<32` → 空指针经 `Compare`+`Select` 归零 → `IntToPointer`），结果是 `pointer(Raw)` 值而不是 GC 根；cage id 恒 0，generation 取 `CAGE_GENERATION_MIN`，写槽后显式发 `GcWriteBarrier`（自动屏障只看 value provenance，Raw 字不触发），`GcAlloc` 同时携带 `compressed` 标志与对象头表示同源。实例侧对每个槽 `Load(pointer(Raw))` 后立刻 `DecodeCompressedRef`，结果 provenance 是 `GcHeap`——解码值是普通引用，可进入 Capture storage、赋给 local 或参与合流，不需要对 `PtrOffset`、cast 或 merge 的任何放宽。其余对象字段与全部引用值（寄存器、栈槽、ABI、栈根声明）保持全指针；`compressed_root_slots` 在本口径下恒为 0。机器码解码序列（抽 cage id、generation 校验、offset、bounds、拼回指针）由后端 `Legalize`/`SelectInstructions` 展开。

`RuntimeRaw` 的 local pop/bump 可以留在无 safepoint 的短序列；refill、remote return publish、GC assist、mark mailbox drain、credit termination、handle resolve、radix forwarding、range coalescing 和 platform call 必须落到带正确 stack map/effect 的 slow edge。raw message 只携带 stable descriptor 或 handle，不能借此把 managed payload 当作 raw slot。

block terminator 固定为 `Jump`、`Branch`、`Switch`、`Invoke`、`Return`、`ResumePanic`、`TailCall`、`Trap` 和 `Unreachable`。可能 panic/unwind 的调用必须使用 `Invoke`，它同时提供 normal 和 unwind 边；确定不 unwind 的调用才使用普通 `Call`。`TailCall` 只允许在没有待执行 cleanup、调用/返回 ABI 完全相同、当前 frame 无活跃 stack root且全部参数能放入寄存器时形成；含 stack argument、sret、普通 `ForeignBridge` 或 `ForeignBridge[DirtyCpu]` 的调用不得 tail-call。`ForeignLeaf` 只有在普通 ABI 与 frame 条件全部满足时才可参与同一规则，不能因为 leaf 标记绕过 stack root 或 unwind 检查。


### LIR 固定 pass 管线

LIR 构造后按下列顺序运行：

1. `VerifySsaAndMemory`；
2. `CanonicalizeCfg`；
3. `SparseConditionalConstants`；
4. `AlgebraicSimplification`，只使用严格整数/浮点合法恒等式；
5. `GlobalValueNumbering`；
6. `DeadStoreAndDeadValueElimination`；
7. `CanonicalizeLoops`：构造唯一 preheader、dedicated exit、规范 induction variable和 counted-loop描述，不插入 budget poll；
8. `LoopInvariantCodeMotion`，不得跨越 mandatory statepoint/effect fence；
9. `StrengthReduction`，保持整数环绕、除零和浮点语义；
10. `LoopVersioningAndUnswitching`，只在 runtime alias/alignment check和各版本 effect顺序等价时复制循环；
11. `LoopVectorizationAndUnrolling`，固定 vector factor、unroll factor、vector main loop和 scalar remainder；
12. `LowerAllocationAndBarrierFastPaths`：展开 TLAB分配、普通写屏障和对应 slow edge；`BarrierReserve`在 region外取得足量 buffer permit，`GcWriteBarrierReserved`不得保留 refill edge；
`LowerAllocationAndBarrierFastPaths` 同时固化 owner-local raw class 与 TLAB fast path 的 slow edge；它不能把 return queue、pressure drain 或 range refill 隐藏在 `PollFreeLeaf` 中，也不能改变现有 `NoSafepointRegion` 和 `POLL_BUDGET` 规则。
13. `LowerTargetAbi`，固定 Gugu 内部 ABI 与 C ABI 参数位置；
14. `LegalizeX86_64`，保证每个操作都有目标指令序列；
15. `LowerUnwindEdges`，把携带普通值的 unwind 边改为只传递 Mem 的独立 cleanup 落地块；
16. `ClassifyPollFreeLeafAndPlaceBudgetedPolls`；
17. `LowerPollFastPaths`；
18. `PrepareRegisterAllocation`，分裂关键边并生成并行 copy；
19. 后端指令选择、寄存器分配和 frame layout。

异常调用在 `LowerUnwindEdges` 前可用 unwind 边实参表示清理所需的调用前 SSA 值。该 pass 对每条含普通值的异常边建立独立、单前驱、仅含 Mem 参数的 cleanup 落地块；普通 `Jump` 把新 Mem 和原有普通实参传给原清理块，保留共享清理、原事件锚点与 pointer provenance。只含 Mem 的异常边不改写。不能在调用前拷贝到清理目标槽，因为 GC 可能更新调用点的活跃源根。普通 Jump 的实参使用使源值跨调用活跃，复用已有的 safepoint 根、寄存器分配与并行 copy；展开器只选择 landing PC，不负责 SSA 值搬运。最终 verifier 对已安装及现算 body 都要求所有异常边仅含 Mem。该变更将 `PASS_PIPELINE_REVISION` 升为 12。

优化目标参与整条管线与预编译缓存身份。size 档跳过 `LoopVersioningAndUnswitching` 与 `LoopVectorizationAndUnrolling`；在死值删除后运行 `ShareTerminalBlocks`，只合并无 cleanup、无根初始化/lifetime 事件、无 safepoint 的同形纯计算返回块。块参数和局部结果归一编号，外部输入保留原值身份，重定向入边时保持参数顺序。speed 档不运行该共享 pass。

最终执行闭包之前，size 档还按签名、值定义、操作数与 CFG 结构合并纯叶函数的直接调用目标。入口/导出/`#[used]`、runtime glue、vtable shim、函数取址与 adapter 目标均受保护；不合并带栈槽、safepoint 或副作用的函数。改变调用的 body 重新计算指纹并取消已安装机器码标记。随后从执行根沿实际调用、取址与机器重定位求闭包，同步裁剪 LIR/GIR concrete 与函数元数据，类型宇宙不重新编号。

任何 pass 都不得删除一个仍可能触发调度或 GC 的 safepoint，不得把 GC provenance 降为 `Raw` 以逃避栈图，也不得把 panic 条件变成未定义行为。浮点优化不使用 reassociation、`NaN` 假设、flush-to-zero 或 fast-math。

编辑器物化优化后的指令时，必须为普通和预留版本的 `GcWriteBarrier`、`SharedFieldBarrier` 重映射其 `Store` 编号。共享访问 token 和预留 permit 保持原身份；屏障引用的 `Store` 不得被删除。

`LowerTargetAbi` 当前是校验 pass：它断言调用/返回 ABI 形态（`by_value`/`sret` 参数编号、`ForeignCall` mode、`TailCall` 资格）与「无 i128/聚合普通 value、无无编码操作、`V128` lane 合法且无 pointer provenance、原子约束成立」，不写回新语义；后端指令选择阶段在同一位置替换为真正的 ABI lowering。

`LegalizeX86_64` 已按 `x86_64-v1` 实现真正的机器合法化：它把 `IConst`/`FConst`/`Integer`/`Float`/`Compare`/`Convert`/`Vector`/`Select`/`TrapIf`/`Atomic`/`Fence`/`DecodeCompressedRef` 展开成后端指令表内的物理寄存器序列，逐条过 instruction verifier，并把结果整体交给编码器；目标没有基线序列的 operation（如 SSE2 之外的 `V128` 排序比较、浮点 `VReduceAdd`）是编译错误而不是回退路径。该 pass 只在 descriptor 的 CPU 基线下运行，序列、约束与 clobber 集合进入 codegen fragment。

机器合法化后这些 operation 的 `poll_cost` 取实际机器形式的权重和，而不是 LIR opcode 的抽象权重：`x64::lower::poll_cost` 是唯一来源，`Select`、`TrapIf`、`DecodeCompressedRef` 的展开长度直接反映在路径预算里，权重口径 revision 与 LIR/cache schema 同步递增。

LIR 不直接依赖 backend：`gugu_lir` crate 只依赖 `gugu-base`、`gugu-runtime-abi` 与 `gugu-gir`，`gugu_lir::target::TargetOracle` 声明 LIR 需要的两项目标知识，即机器域 op 的 `poll_cost` 和单条指令的 `legalize` 检查（返回 `LegalizeError`）。backend 的 `X64Oracle` 按 descriptor 的 CPU 基线实现它，driver 在 `gugu_lir::build` 时注入。同一个 oracle 贯穿优化管线、`LegalizeX86_64`、poll placement、`PollSummary` 推导、world verifier 与 `dump_lir` 的 `poll-cost` 输出，因此 LIR 侧的预算与 backend 实际 lowering 不会出现两套口径。

`CanonicalizeLoops` 只把可证明有限 trip count、单 latch、固定非零 step和可比较终点的 natural loop标为 counted loop。任何 loop pass都不得把 backedge引入 `NoSafepointRegion`、复制 region marker或把 operation移入/移出 region。`LoopVersioningAndUnswitching` 与 `LoopVectorizationAndUnrolling` 在 compiler budget poll尚不存在时完成其它会改变循环 trip count、CFG cycle、vector factor或 unroll factor的变换；只有依赖、alias、panic/effect顺序与整数/浮点语义都证明等价时才能变换，浮点归约不能为向量化重关联。vectorizer使用目标 cost model拒绝保守 legalized单次迭代可能超过 `POLL_BUDGET` 的 factor组合。

复制 CFG 子图先为全部 block 参数、指令结果、Mem 与 Invoke 结果分配新定义，再统一重映射普通操作数、边实参及 `Origin::Derived` 基址，并保留每条指令的源码位置。复制不能借用原指令的事件锚点。去开关只改写唯一无条件入口，循环外的值使用必须经出口参数合流；带块内寿命或逐根初始化事件、volatile/atomic 访问等尚不能安全复制的循环保持原状。

工作 CFG 的支配树只求解活跃 block；删除块留下的 arena 空位不属于不可达代码，活跃的不可达块仍使分析失败。空位在返回表中只以自指占位维持 `BlockId` 索引。去开关按本轮开始时的原始 header 顺序各尝试一次；成功改写并剪枝后重新分析当前自然循环，跳过已经消失的 header，不把新复制的 header 加入本轮。后续独立循环仍可优化，嵌套循环不再引用已删除的块（LIR pipeline revision 11）。

budget poll放置后，除 `LowerPollFastPaths`、critical-edge split和不跨 poll的局部 instruction selection外，后续 pass不得再改变循环覆盖范围或把用户操作移过 poll。mandatory statepoint和用户显式 `safepoint_poll()`保持原语义位置；compiler budget poll不是用户可观察事件，放置 pass可以 hoist、sink、合并或替换为 outer-chunk poll，但必须保持下面的路径预算、stack map和 effect边界不变量。

### `PollSummary` 与预算化插点

poll placement在全部 loop transformation与 target legalization之后、寄存器分配之前运行。x86_64 target固定 `POLL_BUDGET = 4096` cost units；该常量、vector/unroll cost model、opcode weight表、`NoSafepointRegion`规则和 strip-mining算法revision属于 LIR/cache schema，不是语言的 wall-clock或时间片语义。每个 legalized opcode在 target表中有 `1..64` 的非零权重；路径累计使用饱和 `u32`，超过 budget即视为超限。普通/dirty bridge、mandatory statepoint和带 entry `StackCheck` 的 managed call终止当前 poll-free区间；`ForeignLeaf` 以完整 budget的 opaque cost计费，仍由 unsafe leaf契约约束真实运行时间。managed inline asm按已解析 opcode权重求和，不能以单个 opaque instruction规避预算。每个 no-safepoint region先验证自身无环且每条路径不超 budget，再折叠成不可切分的 cost segment；插点只能位于 begin前或 end后。

每个 `MonoKey` 产生固定尺寸的 `PollSummary { entry_stack_check, poll_free_cost, has_poll_free_cycle }`。只有同时满足“无 call、无循环、无 safepoint/unwind、frame payload为0、legalized cost不超过64”的函数才是 `PollFreeLeaf`，可以删除 entry `StackCheck`；直接 caller把它的 `poll_free_cost` 加入路径预算。函数地址被获取或经过间接分派时，入口必须使用带 `StackCheck` 的 checked thunk，不能把 leaf cost隐含在普通 `fn` 值里。其它 out-of-line managed函数保留 entry check，因此 caller只依赖 callee内部 ABI中的 summary，不读取 callee body。

body 另存 `PollInterface { summary, leaf }`：world 级不动点在插 poll 之前给出的 caller 可见接口与 leaf 判定。它可能不同于插点后按 body 重算的 `poll_summary`，leaf 判定也无法从插点后的 body 还原；从[内建函数表](monomorphization-cache.md#builtin-function-table)安装的 body 用它播种 callee 接口，poll 对这类 body 不重算不动点、不重建。body `REVISION = 16`，LIR `SCHEMA = 15`。

`ClassifyPollFreeLeafAndPlaceBudgetedPolls` 按以下规则处理每个 CFG：

调用的切断性质取自实际被调者接口，而非仅凭 `Invoke` 的 unwind 边。直接调用已删除入口 `StackCheck` 的 poll-free 叶时，即使调用形式仍为 `Invoke`，也累计调用与叶体成本；保留原有 unwind 栈图，不把它冒充普通 leaf-call ABI。插点后及安装内建函数表时，闭世界按实际被调者接口再次检查预算与无界环。

1. 从 mandatory statepoint、entry `StackCheck` 和已有显式 poll处把路径 cost重置为0；`Invoke`/`TailCall` 终结符与环检测使用同样的切断规则，在终结符前面的成本仍须计入峰值。在无环区域做最大路径 cost数据流，block transfer 同时保留第一次 cut 之前的前缀、cut 之后的最大区段成本和最后一个区段的输出成本。最大值必须覆盖每个区段，不能因后续 cut 遗失已经超限的路径。下一条 instruction 会使值超过 budget 时，在最近一个具备完整 stack map 的合法边界插入 poll；每次插点必须切断实际的正成本区间，不使用固定轮数限制函数大小。在 prologue 之前、活跃 no-safepoint/shared-access 区间内、不可分割的旧引用读取/覆盖/屏障、fresh shared payload 解析或 Flags 比较与分支之间禁止插点。新 poll 处应重放原边界的栈槽寿命及逐根初始化事件，再构造栈图；Mem 只重接该位置的下一消费者。
2. 编译期已知 trip count且“进入循环前 cost + 全部迭代 cost + 最终条件检查 cost”不超过 budget的循环不插 loop poll。环检测仅豁免这类证明成立的回边，而不是把整个循环的 block 从搜索中移除。该证明对循环内各 block 累加所有非 cut 指令的工作量，不能在某条分支的 cut 处丢弃先前工作再乘 trip count；跨迭代可以选择不同分支。嵌套子循环的完整工作量替换其 block 单次成本，并在移除已证明的回边后验证迭代子图无环。移除回边不丢弃累计工作量：对最多 T 次、单次上界 C 的循环，header 继续边保守携带最多 `(T-1)*C` 的已完成迭代，退出边和最终 header 峰值携带 `T*C`，再应用实际指令 transfer；该虚拟历史不回写到 header 的原始输入。真实 cut 仍重置成本；若组合入口与历史导致超限，在合法入口边界切断实际正成本或切断回边，不为虚构的指令插点。poll 与循环展开共用同一常量 trip count 证明：按 induction lane 的符号与位宽解码初值、bound 和 step，以继续迭代的实际分支为准，要求唯一外部入边和一致的回边更新；内层块参数允许原样转发本次 induction，但不得沿外层 header 的其它参数跨迭代追溯；用扩展精度计算次数，并证明最后一次更新在原 lane 可表示。strip mining 另须证明进入内层时 `iv + stride` 不环绕，并核对真实 outer guard、内层 latch 更新和比较方向，才可从 stride/step 推导内层上界。
3. 对仍有超限 poll-free cycle的 counted natural loop，任一 incoming最大cost不为0时先在 preheader插 poll。以 vectorize/unroll后的单次迭代为单位，`optimized_body_cost`取包含 inner latch的最大 legalized路径 cost，`chunk_fixed_cost`取 outer header、limit计算和返回 outer edge的最大固定 cost。若 `chunk_fixed_cost >= POLL_BUDGET` 或 `chunk_fixed_cost + optimized_body_cost > POLL_BUDGET`，必须降低 vector/unroll factor或在合法的无环边界切分，不能产出超限 chunk；否则令 `available = POLL_BUDGET - chunk_fixed_cost`、`N = max(1, floor(available / max(1, optimized_body_cost)))`。一次优化后迭代处理的源码元素数已经包含 vector factor与 unroll factor。
4. counted loop改写为 outer chunk loop与 poll-free inner loop：outer header以规范剩余 trip count计算 `chunk_iters = min(remaining_iters, N)` 和不会产生用户可观察 overflow的 `chunk_limit`；inner loop复用原 induction variable与 latch比较运行到该 limit，不增加独立 countdown、poll branch或 poll-word load；尚有迭代时 outer edge执行一次 interval为1的 poll再开始下一 chunk。分块与展开若绕过原 header，只能绕过纯比较与常量且无寿命或逐根初始化事件锚点的 header，不能少执行条件中的可观察操作；出口实参与展开副本的 SSA 值必须由实际执行的对应定义提供。分块新增的 outer false 边绕过原 header，因此循环外对循环内定义的使用必须经出口边的 block 参数合流，不允许残留直接 SSA 使用或派生来源引用。不能证明这些条件时保持普通循环并在原回边放置预算 poll（pipeline revision 10，strip mining revision 4）。vector main loop、scalar remainder及 runtime-versioned fallback分别计算和验证，最后一段的 outer固定成本与剩余 inner cost沿 loop exit继续传播。
5. 无法形成 counted loop的 reducible natural loop才使用 SSA countdown fallback。按一次最大 poll-free cycle cost计算 interval；interval为1时在 latch直接 poll，interval大于1时每次 cycle只递减 counter，到0才进入 poll fast path。nested loop从内到外处理，已经由内层 poll切断的路径不重复计费。
6. 对 irreducible SCC，在静态频率最低的合法 edge插 poll并重新求 SCC，同频时按 `(from_block, to_block)` ID选择，直到移除所有 poll/statepoint后剩余 CFG无环。
7. tail-call形成前必须合并 caller/callee summary；若转换后产生没有 poll的递归 backedge，按普通 cyclic SCC插点。compiler budget poll只能在本 pass内移动或合并，且不能跨过 mandatory statepoint、用户显式 poll、`NoSafepointBegin/End`、atomic/volatile、write barrier、stack-copy critical section或 cleanup边界；lowering后它就是普通 safepoint effect fence。

`LowerPollFastPaths` 把 counted outer edge和显式 interval-1 poll直接展开为当前 processor普通 atomic word检查，把 uncounted interval poll展开为 countdown与共享 cold poll stub；不存在 poll page或 protected-page trap。counted inner loop不得生成独立 countdown；uncounted countdown是普通 SSA整数，register allocator可以 spill，但不得删除或让不同动态路径错误共享。所有实际 poll-word检查使用相同 `PollResume` map；只有显式 `safepoint_poll()` 和 interval到期的 edge能够进入 shared slow path。函数 entry改由 poisoned `StackCheck` 合并 stack capacity与 poll，不再读取 processor poll word。

## verifier

GIR verifier 至少检查：

- 每个 block 恰有一个 terminator，所有目标和 arena range 有效；
- place 投影类型连续，读取前确定初始化，`StorageLive`/`StorageDead` 配对；
- cleanup 边只沿作用域树向外，panic 与正常出口不混用；
- concrete body 不含泛型参数、未解析 call 或未知布局；
- 每个可能 suspend/allocate/block 的 slow path有 mandatory statepoint；普通 `ForeignBridge` 与 `ForeignBridge[DirtyCpu]` 必须有对应 bridge交接记录，dirty mode必须有额度 admission与 `DIRTY_CPU_BRIDGE` metadata；每个函数的 `max_leaf_reserve` 等于全部 direct `ForeignLeaf stack = N` 的 checked最大值并进入 prologue `required_frame`；
- 每个 heap 引用写入经过 `GcWrite` 或被证明属于未发布新对象初始化。
- `NoSafepointBegin/End` ID稠密、正确嵌套且只来自内部 lowering；region单入口、单出口，无 backedge、safepoint、普通/foreign call、panic/unwind、allocation/refill、park/suspend或未预留 barrier；
- `ScopedViewBegin/End` 的 token、mode、source descriptor和所有正常/panic出口成对；`ScopedRead` projection不得写入、逃逸、进入 foreign frame或跨 suspend，view内 safepoint必须由token root/epoch覆盖；

LIR verifier 至少检查：

`verify_structure` 检查结构不变量，包括 region 嵌套、边界和禁止 effect；固定管线尚未运行屏障预留时，允许 region 内仍有裸 `GcWriteBarrier`，但 `BarrierReserve` 始终禁止位于 region 内。固定管线结束后的 `verify` 再检查 permit 的合法 region 与非零额度、唯一 reserve、支配关系和 shade 消耗，并拒绝区域内残留的裸屏障；poll 预算也在此时追加检查。

- 普通 value 单定义且定义支配使用，block 实参数量和类型完全匹配；
- memory token 在每条 effect 路径形成连续 SSA 链；
- `Flags` 不跨 block、不跨可能改写标志的指令；
- pointer provenance 与 load/store、stack map 和外部调用规则一致；
- `V128` 的 lane、宽度和 target lowering有效，不含 pointer provenance，不出现在函数 ABI或 stack map root中；
- panic/unwind 边、普通/dirty `ForeignBridge` 与 `ForeignLeaf` 的 mode、foreign runtime 交接和 safepoint ID 不缺失；
- `Editor::set_op` 按新 opcode 的唯一 effect 分类同步 safepoint；裸屏障改为已预留屏障后不得留下旧 Barrier safepoint，区域外的 reserve 则保留自身 safepoint；
- 目标 legalization 后不存在 i128、聚合普通 value 或无编码操作；
- `PollSummary` 与实际 entry check一致；把实际 poll、mandatory statepoint和带 checked entry的 managed call视为路径切断点后，剩余 CFG无循环 SCC，任意 poll-free路径的饱和 cost不超过 `POLL_BUDGET`；
- `ScopedViewBegin/End` 在 lowering 后保持成对、source alias与token metadata一致，不能被优化成普通 reference；view的 read/write mode和 relocation修正与对应 GC descriptor一致；
- uncounted fallback的 countdown interval与最大 poll-free cycle cost匹配，只有到期 edge具有 `PollResume`；
- 每个 `NoSafepointRegion` 的 marker、effect fence和 reason匹配 GIR，legalized机器CFG无 backedge，全部路径cost不超过 `POLL_BUDGET`，marker内没有 blocking/slow edge；

release 编译器在进入代码生成前也必须运行完整 verifier。验证失败属于编译器内部错误并停止产出镜像，不能降级成保守机器码继续运行。

`BuildLir`（query 15，schema 49）按具体实例键、GIR/布局、late、placement 与目标指纹隔离缓存。输入身份只在 query key 里：body（revision 45）不携带整世界输入指纹，同一实例在任何 world 里降级出同一份 body，restore 只核对 revision、实例与目标。构造结果与缓存恢复都必须经过同一结构 verifier，只有校验凭据能够进入 backend/image plan；失败诊断为 `E0057`。此构造边界验证 SSA、Mem、source scope、指针来源、原子序与 region/barrier 的结构，不要求尚未运行的屏障预留 pass 已经完成，也不冒充 target legalization、预算化 poll、寄存器分配或机器码联合校验。固定优化管线在 world 级确定性运行、不写入该缓存；冷/热编译必须得到相同的 `dump_lir` 与 `lir_fingerprint`，每个 pass 之后运行结构 verifier，整条管线结束后运行完整 verifier。

## IR dump

`BuildLir` 之后的结构检查还包含 publish 区域的 raw 平面契约：`OwnershipPublish`/`RootPublish` 区域内只允许状态写入、字段读写、屏障记录、scoped/shared view 管理与登记原子操作；原子访问必须形成 Release/Acquire 配对（chain link 使用 Release、batch tail exchange 使用 AcqRel、consumer link load 使用 Acquire），禁止新增全局 `SeqCst`；可移动对象的内部地址（`GcInterior`）不得穿过 publish 边界。该检查先于通用指令校验运行，违规诊断为 `E0058` 并阻止镜像计划。

平台调用在 GIR 与 LIR 各有一层 verifier：GIR 拒绝 `NoSafepointRegion` 内的 `PlatformCall`，LIR 检查 arity、operand 类型与 provenance（禁止 managed 指针与 stack provenance 进入平台操作数），并按操作核对结果 lane——`reserve_aligned`/`wake` 返回 `I64`，`wait`/`low_memory_hint` 返回 `I8`，`entropy` 返回 `Raw` 指针，其余无结果。`wait` 是挂起点（`Suspend`），其余只跨越 syscall/CRT 边界（`CallReturn`）。

同一结构检查还包含 LIR 资源隔离闸门：resource 类描述符由 `ResourceAction` 的 acquire/release/transfer/finalize 调用登记的类型描述符汇总，任何 `RegionAlloc` 的目标描述符落在该集合内都诊断为 `E0059`（ResourceInvariant）并阻止镜像计划；`RegionPublish`/`RegionReset` 只能作用于 `RegionAlloc` 产生的 region 指针，其隔离由 `RegionAlloc` 闸门传递保证。

`-Zdump-gir`、`-Zdump-lir` 和 `-Zdump-runtime` 只属于编译器开发接口。dump按稳定定义路径、block ID和 value ID排序，显式打印类型、provenance、memory token、normal/unwind边、source span以及 `NoSafepointRegion` ID/reason/begin/end。地址、hash表桶序和线程编号不得出现。开发开关不进入语言规范，正式 CLI未启用内部选项时不得接受这些参数。

## 参考实现资料

- [Rust 编译器开发指南：MIR](https://rustc-dev-guide.rust-lang.org/mir/index.html)
- [Rust 编译器开发指南：单态化](https://rustc-dev-guide.rust-lang.org/backend/monomorph.html)
- [Go 编译器 SSA 说明](https://go.dev/src/cmd/compile/internal/ssa/README)
- [OpenJDK counted-loop safepoint strip mining](https://bugs.openjdk.org/browse/JDK-8223051)
- [OpenJDK loop strip-mining iteration control](https://bugs.openjdk.org/browse/JDK-8186027)
- [OpenJDK counted-loop safepoint performance](https://bugs.openjdk.org/browse/JDK-8195117)
- [Go non-cooperative preemption proposal](https://github.com/golang/proposal/blob/master/design/24543-non-cooperative-preemption.md)
- [OpenJDK thread-local handshakes](https://openjdk.org/jeps/312)
- [LLVM statepoints](https://llvm.org/docs/Statepoints.html)
- [Wasmtime interrupting execution](https://docs.wasmtime.dev/examples-interrupting-wasm.html)
