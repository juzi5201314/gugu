# AST 与 HIR

本章规定 Gugu 编译器前端从源码快照到已解析、已解析名称且已完成类型检查的 HIR 的内部表示。这里的“必须”约束同一编译器构建中的前端、查询缓存、诊断器和后续 lowering；它不是跨编译器版本的公开 ABI。语言可观察规则仍以 [`spec/`](../spec/overview.md) 为准。

## 权威边界

[语法](../spec/syntax.md)、[词法](../spec/lexical.md)、[声明](../spec/declarations.md)、[表达式](../spec/expressions.md)、[模式](../spec/patterns.md)和[类型](../spec/types.md)唯一规定程序是否合法及其含义。本章只规定合法源码如何存入 AST/HIR和如何携带已经确定的语义选择；节点列表不是第二份语法，lowering表不得改变上游求值顺序、错误出口或绑定规则。两侧不一致时必须修订 internals，不能用前端实现反向解释 spec。

官方 compiler使用 Rust 2024实现；本章的数据结构、query和 verifier按 Rust实现约束书写，但不能把 Rust类型、借用或 ABI暴露给 Gugu程序。

## 阶段边界

前端具有下列固定阶段脊柱；类型检查、早期/late comptime、源码宏展开和抽象分析是显式
query 依赖，不靠可变的全局 phase 回跳：

1. `source_snapshot` 固定本次 action 可见的源码字节和逻辑路径；
2. `lex` 生成 token、换行和注释 trivia；
3. `parse` 生成 AST，不做名称解析和类型判断；
4. `configure` 求值 `cfg`，删除未启用的模块项；
5. `collect_definitions` 为当前展开轮次的模块项建立定义表；
6. `resolve_imports` 和 `resolve_bodies` 解析路径与局部绑定；
7. `lower_hir` 消除纯语法差异并建立 owner-local HIR；
8. `check_signatures` 固定声明类型，并按需 type-check comptime callee body；
9. `expand_source_macros` 执行当前轮次的 `comptime source` 脚本，解析
   `ParsedSource`，登记展开记录并合并生成 AST；
10. 若第 9 步产生新的源码，回到第 4 步开始下一展开轮次；没有新源码宏时，进入
    类型形成和 body 检查。展开轮次受[编译期执行](../spec/comptime.md)的深度、次数、
    字节数和 AST 节点预算约束；不能把半初始化定义表交给下一轮；
11. `evaluate_type_comptime` 固定数组长度、判别值、repr 和泛型实参等早期类型形成输入；
12. `type_check` 生成普通 body 的表达式类型、调整、trait/impl 选择和效果表；
13. `evaluate_early_body_comptime` 固定除 late comptime 外影响布局和控制流的编译期值，
    并为每个 late 求值闭包建立稳定 `LateConstKey`；
14. `validate_hir` 验证穷尽性、确定初始化、控制流出口、安全边界和 late 闭包不反向影响
    类型、源码宏、impl 选择或可达性；
15. `build_generic_gir` 生成已完成语义选择的 generic GIR；late 值保留为
    `LateConstRef(LateConstKey)`；
16. `collect_mono_roots`、`instantiate_gir` 闭合可达单态化实例图并固定具体布局输入；
17. `freeze_type_universe` 收集具体类型，按稳定类型键分配稠密 `TypeId`，产生不可变
    `TypeUniverseKey`；
18. `evaluate_late_comptime` 只读取冻结 type universe，生成不可变 late 常量表；
19. `abstract_analysis` 对闭世界可达实例在 generic GIR body 上求范围、别名、内存版本、
    效果、可达性和调用摘要固定点，并消费 late 常量表；证明写入分析 world，不回写 HIR；
20. LIR lowering 和代码生成只消费上述稳定结果，不能重新执行源码宏、早期 comptime，
    或让 late comptime 产生新依赖。

源码宏 query 只能读取当前展开轮次已经冻结的源快照、配置、定义、签名和编译期输入。
生成的定义必须在下一轮重新 configure、收集和解析；同一轮不允许宏读取自己或同轮
后续生成的定义。这样宏依赖始终沿展开轮次单向前进，间接递归由 expansion budget
或显式 cycle 诊断终止。

每个 query 只读取不可变产物。`TypeCheck(owner)` 可以依赖它引用的
`EvaluateEarlyComptime(def,args)`；`ExpandSourceMacro(call,round)` 可以依赖宏脚本的
`TypeCheck`、早期编译期值和 `ParseSource`；`EvaluateLateComptime(key, universe)` 只能依赖
冻结的 `TypeUniverseKey`、早期常量和已登记 capability；`WholeProgramAnalysis(world)` 可以
依赖已验证的 HIR、generic/monomorphic GIR、late 常量表及调用摘要。相同稳定 key 再次出现
在普通依赖栈即按 cycle 诊断，允许的递归只由对应 query 显式求 SCC 或 fixpoint，不能读取
半初始化结果。
诊断收集器可以并发接收消息，但不得回写 AST/HIR。某个 query 失败时，下游只可以处理
显式错误占位以继续产生同一根因附近的诊断；错误占位不得进入 GIR、单态化或持久成功
产物。

`select` 分支列表与普通块使用一致的闭合边界：遇到 `)`、`]`、`}` 或 EOF 结束列表，由对应外围解析器消费其闭合符。表达式错误占位不消费闭合符，分支列表不能在这些位置重新进入下一轮解析，否则一个非法调用参数会无限追加错误分支。

方法查找将没有满足 impl 约束的候选与歧义等选择错误分开。前者只暂存诊断，供自动解引用结束仍未命中时使用；后者立即结束查找。选中内层方法后只记录它的解引用次数、借用调整和待证明义务，不传播外层已淘汰候选的约束。

推迟方法的 impl 约束前，复用重叠检查的 `SelfHead` 判断外层类型是否可能匹配。只有找不到同一 trait 的可用假设或相容实现头时，才排除这个候选。参数、投影、动态与不透明类型及编译器可能直接合成的 trait 证据保守保留；该检查不能替代推断收敛后的完整约束证明。

方法派发记录中的自动借用以已选择的 `Self` 和接收者签名为准：签名首参为 `&Self` 时记录一层借用，即使 `Self` 本身是引用；HIR 与 GIR 保留这层引用槽借用，不把 `&&T` 压成 `&T`。GIR 只有在实参与形参类型相同时直接传递已有引用。`std.fmt` 的引用 `Print` / `Debug` 通过普通泛型 impl 转发，类型约束、单态化和缺失实现诊断均走普通 trait 路径。

操作符经 trait 派发时，`Eq` 和 `Ord` 的两个形参都是 `&Self`。若操作数仍含推断变量，先按同一 `Self` 递归约束两侧，再默认化剩余数值字面量并选择实现。带独立右操作数类型的 `Add[Rhs]` 等不施加该相等约束。`TypeCheck` schema 44 使旧的比较类型错误和方法候选歧义诊断失效。

函数项实例化从声明的原始签名代入捕获参数与显式实参一次。方法选择已替换的调用点签名只用于恢复绑定，不能再次对它应用 impl 的同名参数绑定；否则 `T = Option[T]` 会错误展开成 `Option[Option[T]]`。

紧接实参列表的 `::[...]` 直接归属 `Call.type_args`，普通调用与 `async` 调用共用这一路径。不能留下脱离语法树的中间 `TypeApp`：它的未激活范围会遮住仍然有效的被调函数和类型引用。`source.parsed` schema 2 与 `TypeCheck` schema 43 使旧的 AST、表达式编号和引用事实失效。

`TypeCheck` schema 35 在局部槽来源旁保留等长的读取位表，并记录解析到局部槽的源码位置，供 `unused` 区分遮蔽、读取和纯写入；内建物化语义表使用相同版本。局部槽、局部使用与 must-use 位置复用完整 `Location`，包含源文件、展开身份及字节范围；verifier 对照各自源码快照检查范围，HIR 绑定合并也使用完整位置，`LowerHir` schema 21 使旧局部来源结果失效。诊断在类型检查完成后按现行词法级别生成，不把旧级别的诊断冻结进语义缓存。生成代码沿展开调用链继承 lint 级别，各层仅收集同文件、同展开的属性范围。

`dead_code`、公开重导出的引用统计和声明名称定位复用模块已有的项范围索引。键包含文件、会话源码表、展开身份和字节起止位置；同范围保留 arena 中最先登记的项。名称位置仍取首个有标识符的匹配项，再回退到字段、变体和完整声明范围。索引不决定诊断顺序。

引用统计先按文件、展开身份合并禁用节点的范围。形参和 `match`、`select` 分支以整个节点为界：参数类型和构造器模式的路径未必有独立的表达式编号，只排除表达式会漏掉这些路径。

查询词法 lint 级别时，非展开位置直接查询本文件；展开位置依次应用调用链上各层来源的属性，遇到不可降级的 `forbid` 即可停止。禁止降级检查和级别查询共用声明、表达式、语句、字段、变体及形参的作用域遍历；级别查询只收集同一来源中包含诊断位置的节点。整个模块没有节点外层属性时，处理各来源的文件级属性后无需再遍历节点。文档注释不构成级别覆盖。newtype 的唯一字段直接保存在所属项内，不在通用字段表中；遍历启用的结构体项时单独带上它的属性范围。API 文档与字段诊断共用位置名 `0` 和字段类型的源码范围。

生成片段经过 cfg 裁项后、活动位图与宿主合并前，校验器只为启用节点上出现的 `allow`、`warn`、`deny` 名称查询调用处的有效级别。继承到的 `forbid` 位作为片段所有顶层作用域的基线，与片段内的禁止位一并检查。没有此类覆盖时跳过调用链查询。冲突使用生成属性的范围，复用展开诊断的调用链回锚。

源码宏的项、语句在列表拼接后不再参与下一轮展开，但脚本体的配置位仍区分已展开与被删除。引用统计读取展开记录中的脚本范围，按文件、展开身份和位置定位脚本，并用常量求值器的词法绑定查询排除脚本内的同名绑定；外围函数的运行时局部槽不进入脚本。此过程不重新求值，也不依赖生成函数是否保留。

`abstract_analysis` 在 `LowerHir` 冻结之后消费 generic GIR body。当前管线为
`BuildGenericGir` → `mono::close` → `late::run` → `attach_fragments` →
`WholeProgramAnalysis` → `EscapeAndPlacement` → `PublicFunctionSummary`。
证明只写入 `AnalysisWorldV1.proofs`（不回看 `CheckedSemantics` 侧表，不删除检查节点，
不回写 `RuntimeCheck`）；query kind 仍为 `WholeProgramAnalysis`。
placement 只写入 `GirWorldV1.placement`，不回写 HIR，也不改写 GIR CFG。

第 16 步闭合可达实例图：`CollectMonoRoots` 与 `InstantiateGir`
从冻结 HIR 与 `CheckedSemantics` 收集调用边（见[单态化与编译缓存](monomorphization-cache.md#mono-closure-public-digest)），
分析身份键为 `MonoKey`。`InstantiateGir` 不从 GIR 重解析调用边。

## 索引与 arena

数组长度在语义类型中使用 `ArrayLength::Known(u64)` 或符号参数引用；冻结 HIR
把参数引用改写为声明 owner 与参数序号，不保存源码表达式。comptime 泛型实参
以独立的 `Const` 形式参与名义类型与函数项实参，不能当成运行期类型。
检查普通调用时，名义类型实参中的待定常量与数组长度共用同一推断变量，不能把内部占位名当作已确定的符号参数。
匹配方法时仍区分常量槽与类型槽；只在统一当前槽时解开常量占位符。诊断把未决实参显示为 `_`，不暴露内部编号。
关联函数前缀和记录构造式省略实参时均按声明创建推断槽。类型槽保持普通变量，常量槽保留种类标记，不能只根据形参数量创建一排类型变量。
记录构造先解析调用上下文已有的绑定；未定类型变量、动态接口和不透明返回类型不能代替要构造的类型。此时从记录名或限定的枚举变体取得声明，用字段约束类型与长度，最后再检查外层约束。
单字段元组结构体和记录式构造共用类型路径的泛型实参检查。没有显式实参时，先用已确定的同名义类型约束载荷；否则为声明中的类型和常量分别引入推断槽，再由载荷和外层用法确定。局部值的下标调用不进入这条路径。构造器查找使用接口转换前的具体结果类型，不能把转换后的 `dyn Trait` 或 `impl Trait` 用作构造器所属类型；`LowerHir` schema 升至 27。
解析非枚举构造器时，完整路径与类型声明按定义身份比对；导入或再导出后的末段不必与原声明名相同。枚举需要先匹配所属类型，再按变体名选择。表达式和模式共用此规则。
检查省略泛型实参的限定调用时，若关联方法查找无候选，且枚举没有同名关联成员，按该枚举的元组式变体检查。复用查找时已有的类型头和推断槽，避免为一次调用引入两组变量。已有方法、约束错误和不同类型参数遮蔽的路径不进入该分支。
无载荷变体复用相同的路径判定。确认是无同名关联成员的省略前缀后，类型检查和 HIR lowering 都跳过关联常量查找；类型检查优先使用同一枚举的上下文实参，否则保留推断槽。`LowerHir` schema 升至 29。
实现体中的 `Self` 构造和模式按所在 impl 的已形成类型选择字段和变体，不把声明名重新拼回路径。类型检查与 HIR 使用同一解析入口，作为方法接收者的无载荷变体只解析接收者前缀。未绑定到具体声明的 trait 默认体不能猜测实现者的结构。
解析 `Enum[T]::Unit.method()` 的接收者时，类型前缀使用接收者自己的分段范围，不从方法名倒推泛型参数的位置。检查与 lowering 共用无载荷变体选择，并保留同名成员的既有处理方式。
对 `T::Unit[i](x)`，解析保留末段的下标表达式。若类型检查确定无载荷变体通过 `Index` 取值，HIR 先构造变体并应用下标，再间接调用结果；取值方法的派发签名与被调用函数的签名各自保留。
推断结果可以是具体值，也可以是外层函数的 comptime 参数；后者在对应实例中再取值。
重复数组的长度和函数体内的 comptime 参数读取保留符号形式到单态化，不能提前
请求具体布局。当前只保存独立参数，不保存参数算术表达式树。

规范的数组初始化循环在语义 checker 中证明，结果由 `CheckedBody.array_init_loops`
交给 HIR `For.initializations`。每个目标数组一份计划，保存数组 local、循环变量 local、唯一元素写入的
statement 以及已解析的 `ArrayLength`；不在循环体内把整个 local 视为已初始化。
只有正常循环出口获得完整初始化事实。GIR 消费计划，在指定 store 禁止旧租约释放，
正常出口把数组写入状态提升为 Whole，并用 local 的 `element_initialization` 标记传给 LIR。
数组直接使用既有的栈或堆放置，存储建立时全零填充；不使用暂存数组或出口整数组复制。
根有效位和异常清理不能由前端初始化布尔值替代。

清理块注册时只保留类型检查需要的临时初始化状态，不发布逐项初始化计划。到达同一清理循环的各次退出按数组写入位置比较首次写入集合，而不比较重复检查时分配的局部槽号。集合相同只保留第一份计划；一条路径需要首次写入、另一条需要普通更新时，在相应赋值目标处报告冲突。

前端使用稠密 `u32` 索引和 `Vec`/切片 arena，不使用指针作为节点身份：

| 名称 | 表示 | 作用域 |
|------|------|--------|
| `SourceFileId` | `u32` | 一个编译 action 的源码表 |
| `Symbol` | `u32` | 一个编译 session 的 UTF-8 字符串 interner |
| `AstNodeId` | `{ file: SourceFileId, local: u32 }` | 一个源码文件 |
| `PackageId` | `u32` | 已解析的闭世界 package 图 |
| `DefId` | `u32` | 本次编译的定义表 |
| `LocalHirId` | `u32` | 一个 HIR owner |
| `HirId` | `{ owner: DefId, local: LocalHirId }` | 本次编译的 HIR |
| `TyId` | `u32` | 编译器类型 interner；不同于运行时 `TypeId` |
| `ConstId` | `u32` | 规范化编译期值 interner |

这些表的元素数量必须小于 `u32::MAX`；达到上界是 `implementation-limit` 编译错误，不能截断或复用仍存活的索引。实现中的索引构造函数必须用 `debug_assert!` 检查从 `usize` 到 `u32` 的转换。

`AstNodeId.local` 按语法节点起始 token 的先后顺序分配；同一起始 token 的父节点先于子节点。session 的 AST、Symbol 和 SourceTable 身份不得进入持久 HIR。冻结 HIR 可以编码它自身按稳定定义键和确定性遍历重建的稠密索引；这些索引必须连同完整定义、类型和 owner 表一起验证，不能作为跨 query 的独立身份。跨 query 的持久身份由[单态化与编译缓存](monomorphization-cache.md)定义的稳定键承担。

`PackageId` 按锁图中的 canonical package identity byte序分配，`SourceFileId` 再按 `(PackageId, logical_path bytes)` 分配；目录枚举和并行读取完成顺序不参与。`Symbol` 只在 session内点查，持久编码始终写原 UTF-8 bytes，因此 interner插入时序不构成稳定身份。

每类节点独立存放在连续 arena 中。节点之间只保存索引、短枚举、`Span` 和必要的小型标志；可变长度子项保存为同一 arena 内的连续范围 `{ start: u32, len: u32 }`。这种表示的上界来自前述 `u32` 限制，主要访问模式是按 owner 全量遍历和稠密点查，因此不得把每个节点独立装箱或把稠密 ID 放入 `HashMap`。

## 源码快照、token 与 span

`SourceSnapshot` 固定以下字段：

```text
SourceSnapshot {
    logical_path: normalized package-relative UTF-8 path,
    content: immutable byte buffer,
    content_hash: BLAKE3-256,
    line_starts: sorted u32 byte offsets,
    ascii_lines: one bit per line,
    column_checkpoints: sparse byte-offset / Unicode-scalar-column pairs,
}
```

单个源码文件不得达到或超过 4 GiB。源码必须先通过 UTF-8 与词法换行规则验证；`line_starts[0]` 固定为 0，之后只记录规范化识别出的行首。诊断的行列从原始字节快照计算，不能依赖宿主换行转换。

加载器将文件缓冲区或已解码的字符串直接移交快照；借用输入时才复制正文。所有入口共用逻辑路径、长度、BOM 校验和内容索引，摘要按原始 UTF-8 字节计算，不按换行符重新编码。已验证文本建立非 ASCII 行检查点时，不再逐行解码校验。

`SourceMap::prepend_builtin_prefix` 先检查内建路径自身是否重复，再与既有路径索引核对并检查文件编号容量。全部通过才移动快照和重建索引；前缀沿用 manifest 顺序，用户部分按逻辑路径排序。失败时快照、索引与会话身份不变，原 `Span` 仍可恢复，也可更正前缀后重试。

UTF-8 校验失败时还没有可供查询的快照。源码层按相同的物理行规则扫描合法前缀，只在最后一行计算标量列数，把首个非法序列的字节偏移和行列一起交给诊断层。此路径不保存源码副本或整份行首表，也不重新读取文件。

`ascii_lines` 与 `column_checkpoints` 是从不可变源码派生的会话内索引，不参与源码身份与持久编码。ASCII 行通过字节差直接得到 Unicode 标量列号；非 ASCII 行按不超过 32 个标量间隔保存检查点，从最近检查点扫描到查询偏移。CRLF 中间的字节边界仍属于前一行，查询时至多额外扫描 CR。每个非 ASCII 行的行首都有检查点，检查点偏移严格递增。

`Span` 的持久位置身份为 `{ file: SourceFileId, start: u32, end: u32, expansion: ExpansionId }`，使用半开字节区间。进程内完整 span 另持有共享的逻辑路径句柄，克隆 span 不复制路径分配；canonical Span 序列化仍保持原 `PathBuf` 形状。原始源码的 `ExpansionId` 为 0；源码宏生成节点使用非零展开记录，不伪造为调用点原始 span。内建 lowering 生成节点仍使用父节点 span 和非零的内建 lowering 原因编号。

内建解析表保留固定源码前缀内的 AST、token、符号和展开编号；首次解码验证 arena 引用范围与无环结构，安装时按相同路径和内容摘要恢复生成源码。解析表中的 Span 只编码文件号、起止字节和展开号四个 `u32`，不重复保存路径及行列；解码后的未绑定位置不分配路径。安装时 `SourceMap::restore_span` 验证文件、展开及 UTF-8 边界，再从已验证源码重建路径、行列和会话绑定。追加的探针与用户源码继续使用正常解析路径，其编号不得进入这份共享解析前缀；其它诊断和缓存的 Span 编码保持原有契约。

源码宏的每次成功展开登记一个不可变 `ExpansionRecord`：

```text
ExpansionRecord {
    id: ExpansionId,
    parent: ExpansionId,
    macro_call: Span,
    macro_definition: Span,
    generated_source: SourceFileId,
    fragment_kind: SourceSlot,
    source_hash: BLAKE3-256,
}
```

`ExpansionId` 在一次 action 内按外层调用位置、展开轮次和生成片段顺序确定分配；它不是持久语义身份，不能进入稳定定义键、`MonoKey` 或规范常量值。生成节点的路径解析上下文由语言规范的 source slot 规则决定，不能用 `ExpansionId` 的数值偶然消歧。

`SourceMap::register_expansions` 排序后按单项登记规则逐条验证和追加，使同批后项可以引用已登记的前项。任一项出错时退回批前的记录数，保留早先已成功的批次，并返回排序后的首个错误。

lexer 输出一个连续 `TokenBuffer`。每个 token 保存 `kind`、半开字节区间和可选 `Symbol`；空白、换行、行注释（`//` / `///` / `//!`）和可嵌套块注释作为 trivia 连续保存在每个 token 的前导范围里。文件末尾的空白和注释归属 EOF token，全部 trivia 恰好覆盖一次，生成片段沿用同一规则。AST 不复制注释正文。格式化器读取同一 `TokenBuffer` 与 AST，因此注释、raw 字符串和字面量原始拼写不会在解析阶段丢失。

`.` 后接数字、以及整数后的孤立 `.`，都拆成 `Dot` 与 `Int`，不形成 `Float`。行末能否结束语句由记号的 `continues_line` 谓词（二元运算符、`(`、`[`、`{`、`,`、`.`、`::`、`..`、`:`、`=`、`=>`、`?`）加上 parser 的括号深度共同决定；词法器把换行保留为 trivia，不插入 `terminator`。`#[]` / `#![]` 内部是扁平记号；词法器校验闭集属性名与 `repr`/`derive`/lint/`ffi`/`cfg` 记号形状，不求值 feature 或自定义 cfg。

属性名的校验分发和拼写候选由同一张登记表生成。合法属性直接分发，只有未知属性才遍历候选。`derive` 和 lint 属性共用名称列表校验，各自从原有闭集取候选。词法诊断与字段、模式、局部名和方法的拼写提示共用 ASCII 单次编辑比较，不构造编辑距离矩阵。各调用位置仍自行限定名称来源和可见性。

校验嵌套 `cfg` 谓词时，每层保留自己的左圆括号作为空组诊断位置。属性校验只在当前属性体中标记错误记号，不回扫此前的声明或属性。

求值时，`cfg` 每层只统计子谓词总数和为真的数量，不收集结果列表；即使真假已经确定也继续检查其余参数。键值使用普通字符串的解码器，没有转义时直接借用记号正文。

块尾不是语句列表的成员，而是块上的可选表达式引用。配置遍历只记录需要移除该引用的块，校验成功后统一清空这些块的 `tail`，不移动 arena 节点或更改原始记号。生成的语句片段在拼接前按活动位过滤自己的可选尾值。常量求值、类型检查与 HIR 降低因此看到同一个块结构。

`derive(Clone, Eq, Ord, Hash, StableHash, StableOrd, Print)` 在 cfg 裁项后的展开阶段生成普通 impl，复用片段 parser、AST 列表范围修正与展开来源记录；源码宏新生成的声明也经过同一派生步骤。每模块以稠密 ItemId 游标处理新增声明，避免重复生成。Clone 的构造表达式保留完整类型实参，无字段结构体和无载荷变体也保留原实例的泛型参数。枚举 Ord 先分别取得两值的变体声明序号，序号相同时再比较字段，生成规模与有效变体数和字段数之和成正比；Hash 先馈送变体序号，再复用逐字段馈送逻辑。稳定 marker 生成 unsafe impl，并验证同一声明的前置派生要求。模块内保存派生 impl 与原声明的对应关系，纳入语义名称指纹；语义模型在所有名义字段和 impl 收集完成后，把实际字段类型的义务写入现有 impl 义务表。方法体假设、trait 选择和冻结 HIR 共用这些义务，不给未参与字段的泛型参数增加约束。闭合字段缺少实现时直接定位原字段声明。`LowerHir` schema 18 使未保存派生字段义务的旧产物失效。

结构体派生在有效字段为空时，用普通的 `_ = 参数` 显式消费不参与方法体的引用。`Hash` 不向 hasher 写入内容，`Print` 仍使用输出参数。这样生成的方法可以在 `forbid(unused)` 下正常检查，无需跳过展开源码的 lint，也不更改用户的词法级别。

源范围的包含关系同时比较文件身份、展开身份与字节范围。泛型参数、Self、trait 义务、不透明返回类型和匿名 body 的外围作用域都遵守该关系，不能因生成文件中的偏移与宿主文件重合而串用另一声明的上下文。

名称定义回映 AST item 的会话索引同样使用 `(module, SourceFileId, ExpansionId, start, end)`。主入口适配器与源码宏的独立生成文件可以具有和宿主声明完全相同的字节范围；文件与展开身份必须参与映射，不能把合成入口的 body 或签名错配给用户 `main`。

`Clone` 调用保留到单态化选择具体字段实现；不能在 generic GIR 中把未知 `T: Clone` 提前改成浅复制。标量内建 Clone 绑定 `std.mem.clone_value`，借助普通引用取值路径完成具体类型的语义复制与 COW 封存；Option、Result、数组和 Vec 使用标准库泛型 impl 递归调用元素实现。元组 Clone/Eq 绑定 `std.mem` 的异构参数包 helper，按现行 Ordered 元组布局逐字段处理，并在字段 clone 返回后重新从受管引用取得写回地址，避免跨 safepoint 保留原始地址。

点分全局值路径在类型检查与 HIR 构建中共用声明根解析：先匹配完整声明，失败后寻找最长的可见 const/static 前缀，剩余段按普通字段投影。字段访问、赋值、借用与方法接收者保持同一声明依赖和静态存储身份，局部绑定仍优先。

`f"..."` 展开为 `FStringStart`、文本片段、插值开闭与内部表达式记号、可选格式说明和 `FStringEnd`。插值内禁止再写 `f"..."`。

非法 UTF-8 在快照阶段拒绝。未闭合字面量/注释、无法形成 token 的字节、非法转义/数字/属性生成词法错误 token 与诊断 `E0009`–`E0019`；parser 必须消费该 token 并建立只覆盖当前恢复范围的错误节点，保证恢复过程单调前进。Frontend 在存在词法诊断或 `Error` token 时失败，不得把错误占位交给 IR 或 image plan。

## AST

### 文件与公共节点头

一个文件的根为：

```text
AstFile {
    source: SourceFileId,
    inner_attributes: AstRange<Attribute>,
    items: AstRange<ItemId>,
    eof_span: Span,
}
```

所有 AST 节点共享逻辑头 `{ id: AstNodeId, span: Span }`。声明节点另有按源码顺序保存的 `attributes`、`visibility` 和 `name_span`。parser 不展开别名、不解析路径、不选择 impl，也不把标识符字符串改写为定义编号。

局部 `static` 保留名称在合并记号表中的下标。`source.parsed` schema 3 在装入 AST 时检查这个下标。`unused` 和 `non_screaming_case` 使用名称记号的字节区间，并沿用原语句的文件和展开身份。类型检查与 HIR 仍以完整语句位置匹配同一静态槽，不改变绑定身份。

变参槽也保留参数声明的完整位置。生成局部 lint 诊断时，按文件、展开身份和参数字节区间查找 AST 中的 `variadic_name_span`；只缩小报告范围，不改变槽与 HIR 的匹配键。这个索引在本轮诊断中由各函数共享。

`ItemKind` 固定包含：

- `Use`、`Function`、`Struct`、`Enum`、`Union`、`TypeAlias`、`Const`、`Static`；
- `Trait`、肯定或否定 `Impl`、`ExternBlock`、`GlobalAsm`；
- `SourceMacro`：尚未执行的 `comptime source` 节点；
- parser 恢复用的 `Error`。

函数、trait、impl、结构体、枚举和类型别名的泛型参数都保存声明顺序、约束和 comptime 标志。结构体字段、枚举变体、trait 项和 impl 项保存源码顺序；任何确定性重排都推迟到定义收集或布局阶段。

### 表达式、语句、模式与类型

`ExprKind` 固定包含以下语法类别：

- 路径、字面量、括号、元组、数组、重复数组、结构体/枚举构造和块；
- `if`/let 链、`match`、`loop`、`while`、`for`、`try` 和 `select`；
- 闭包、`async` 块或调用、独立的 `TypeApp` 函数值、带 `type_args` 的普通调用、方法调用、字段、元组字段和下标；
- 一元、二元、比较、逻辑短路、赋值、复合赋值和半开区间；
- `unsafe` 块、`comptime`、`SourceMacro`、`intrinsic` 和 `asm`；
- `return`、`break`、`continue`、后缀 `?` 和字符串插值；
- parser 恢复用的 `Error`。

`StmtKind` 固定为 `Let`、`LetElse`、`Assign`、`Defer`、`Yield`、`Expr` 和 `SourceMacro`。块尾是否产生值由最后一个表达式语句的 terminator 状态记录，不通过查看源码末字节重新推断。

`PatternKind` 固定为通配、绑定、`&P` 引用模式、字面量、范围、元组、数组/切片、结构体、构造器、or、`@`、rest 和 `SourceMacro`；不存在 `ref`/`ref mut` 节点。每个绑定节点只保存名字、可变性和独立 span；绑定动作由 HIR 按[模式规范](../spec/patterns.md)生成。

`TypeKind` 固定为路径、元组、数组、切片、引用、原始指针、函数、`dyn Trait`、`impl Trait`、never、`SourceMacro`、推断占位和错误类型。泛型实参保留类型实参、comptime 实参和参数包展开的语法差异。

`SourceMacro` 节点保存脚本 body、插入上下文的 `SourceSlot`、展开预算句柄和调用点 span；它不是普通运行时表达式。解析成功并插入后，成功 HIR 不得残留 `SourceMacro` 节点。

操作符在 AST 中使用封闭枚举，不保存运算符文本。Pratt 优先级以更大数字表示更紧结合；`..` 与比较运算符不结合。`async` 的非块操作数只解析一次调用（可含路径/字段链），随后才继续后缀链。`f-string` 的文本与插值片段各自保存 span。数值字面量同时保存原始 token span 和不带目标类型的任意精度整数/十进制浮点解析结果；类型相关的范围和舍入只在类型检查或 comptime 中完成。

### 解析与恢复不变量

parser 必须满足：

- 每个非 trivia token 恰好属于一个最内层 AST 节点或一个错误节点；
- 子节点 span 位于父节点 span 内，按源码顺序引用的 range 单调递增；
- 恢复只能在匹配的闭合分隔符、换行 terminator、分号或模块项起始 token 处同步；
- 一个缺失 token 只产生一个零宽合成 token，不得被多个节点重复认领；
- 解析结果不受目录枚举顺序、线程完成顺序或 hash 随机种子影响；
- 节点身份是文件内稠密 `u32`，禁止把指针当地址或 dump 键；结构 dump 只按 arena 下标与源码顺序遍历；
- 前缀 `unary`/`paren` 在相同起点时父节点 id 小于子节点；中缀 Pratt 与后缀 wrap 先分配操作数再分配父节点，因此父节点 id 更大。

比较运算符与 `..` 不结合：连续出现时发出主诊断，并附着 `Note` 次诊断指向被拒绝的结合方向。`()` 与 `[]` 增加 parser 的分隔符深度，其内部换行只作空白；`{` 单独跟踪花括号深度，块内换行可以结束语句、字段或 `select`/`match` 臂。`if`/`while`/`match`/`for` 的条件、scrutinee 与迭代器禁止把紧随路径的 `{` 当成结构体字面量。AST 节点数或表长度达到 `u32` 上界时发出 `E0026`（`ParseImplementationLimit`）。

块与源码宏语句片段共用语句序列解析：专用语句和赋值解析完成后消费可选分号，表达式语句的分号同时设置丢值标记。块或片段末尾没有分号的表达式保留为尾表达式。声明按各自产生式消费终止符，包括 newtype 声明；分号不作为可任意跳过的空语句处理。

路径的 `.` 只在下一记号是标识符时继续；因此 `use std.io.{print, println}` 在 `.` 后进入分组列表，而 `ch.send(1)` 在表达式里是路径调用（最后一段为方法名），与字段调用 `recv`/`send`/`wait` 在 `select` 臂上等价。

每个 `PathSegment` 独立保存分隔符种类和泛型实参范围。类型上的 `Box[int]::new` 与函数上的 `new::[int]` 不共享实参槽；配置遍历逐段访问实参，避免在路径解析期间丢失类型前缀的实例信息。

## `cfg`、模块表与定义收集

### 配置视图

`configure` 在完整解析后运行，并以本次编译域的不可变 `CfgContext` 求值。上下文固定以下输入：实际编译平台的 `os/arch`、package 已声明与本次已启用的 feature、`test/bench` 模式，以及 `build.gg` 已登记的自定义 flag 或键值。普通 target 使用目标平台；build target 使用 host 平台。未声明 feature、未登记自定义键、错误值类型和错误组合参数必须在定义收集前诊断。

配置结果不改写 parser arena，而为模块、声明、参数、字段、枚举变体、`use` 列表成员、结构体字面量字段、match/select 臂、块语句和表达式列表成员建立稠密 active 表。后续阶段只消费 active 节点：被裁节点不进入导入、名称、类型、comptime 或 codegen。模块级 `#![cfg(...)]` 为假时，整个文件不进入可导入模块表；父节点已被裁时，不再求值其子树属性。

只有删除后仍是完整序列的节点可以 inactive。参数、记录字段、枚举变体、导入列表成员、match/select 臂、块语句、调用/元组/数组等列表元素可以被删除；调用目标、赋值右侧、函数唯一 body、newtype 唯一字段及其它语法必需的单一表达式不能被删除。`cfg` 自身的语法、未知键和值类型始终诊断。

### 模块声明表与导入

每个 target 在前端开始前一次性快照其 source root 下的 `.gg` 文件；目录枚举先排序，隐藏目录、构建输出和符号链接不进入源码树。模块路径由相对 source-root 的规范逻辑路径产生：`foo.gg` 与 `foo/mod.gg` 都声明 `foo`，二者并存是冲突；每个路径分量必须是 ASCII 标识符。稠密 `ModuleId` 先按 artifact source manifest 顺序分配内建模块（占据前缀），用户模块再按模块路径字节序追加在后；仅大小写不同的 active 路径必须诊断，不能依赖宿主文件系统的大小写规则。

定义收集完成后解析 `use/pub use`。本地 module/item、当前锁图解析域内的直接依赖别名和保留根 `std` 分开记录；依赖别名来自 normal/test/build 对应域，不能从未启用域泄漏。brace import 可以同时携带目标实际拥有的多个命名空间绑定。公开再导出沿同一导入图解析；循环、找不到的本地目标、跨模块私有访问和同命名空间别名冲突均在 body 名称解析前失败。`use` 不复制目标定义，也不改变目标可见性。

解析每条再导出时区分未访问、正在解析、已得到绑定和已失败。仅遇到当前解析路径上的项才形成回边；失败状态沿依赖链传播，不允许回退为其他绑定，也不再次报告已记录的错误。仍按原有顺序处理其他导入和最终绑定。

形成源码宏本轮模型时收集仍有活动顶层项宏的目标模块。只有这些模块中尚不存在的项名可暂时不产生绑定，依赖它的再导出本轮也不可用；模块路径、已知私有项、循环和导入冲突仍按普通规则处理。每轮拼接后重新解析，不用占位定义，也不改变宏脚本的求值次序。形成最终模型时待展开集合为空。

### 稳定定义身份

类型、值、模块、构造器和字段使用分离命名空间。定义候选按精确锁图 package identity、模块规范路径、父定义、源码位置和封闭定义种类收集；局部变量不进入全局定义表，它们在 HIR 中使用 owner-local `LocalBindingId(u32)`。同一作用域、同一命名空间的重复项在稳定身份分配后统一诊断，并附带首次声明范围。

模块内的单段路径按使用位置选择启用的声明。显式类型标注、trait 约束和 `::` 前缀查类型，普通值路径的根查值。构造器探测依据当前前缀末段的分隔符区分 `Route::Front` 与 `Route.Front`，方法接收者不把末尾的方法名计入变体路径。类型检查、常量求值与 HIR 不把含 `::` 的路径截成模块值加字段。没有所需类别时仍保留原声明以产生“不是类型”或“不是值”的诊断。类型头上有同名类型和值的单段实参按对应形参的种类解析；标注、构造和关联路径与 `dead_code` 共用这一判断。尚未确定种类的实参不按显式类型标注处理。语义名称指纹的域为 `gugu-semantic-names-v4`，避免沿用按声明先后顺序解析的缓存。

每个定义同时得到：

- `DefPath`：package identity、模块路径、父定义路径、名字、定义种类和同名消歧序号；匿名字段、impl 和生成定义使用 owner 路径、节点起始偏移与封闭 kind。内建模块的定义一律以固定内建 package identity 作根，不随编译它的用户 package 漂移：物化表按这个根冻结 `StableDefKey`，用户编译必须复现同一批键；
- `StableDefKey`：`DefPath` 的长度前缀规范编码经 BLAKE3-256 得到的 32 字节值；
- `DefId`：按「内建模块的定义先编号（块内保持登记顺序）+ 用户模块的定义按收集顺序追加」分配的稠密 `u32` 编号。定序只看模块是否属于内建块，不看它是否被物化表覆盖：构建期派生与用户编译必须给出同一顺序，物化表沿用的正是它自己派生出来的那一份。`StableDefKey` 仍是唯一的跨块身份，检索引擎按它建索引，编号本身不再由键排序决定。
- `TypeId` 与各侧表（`aggregates`/`interfaces`/`implementations`/`opaques`/`owners`）：降级分两段——内建块的签名、侧表与 body 先整体完成，用户定义再从边界之后追加。类型驻留顺序因此只由「内建块 + 用户追加」决定，加载物化前缀与现算全量两条路径给出同一张类型表；不按「所有签名、所有 body」两趟推进，否则用户入口的类型会插进内建块的中段，编号前缀不再成立。
- `Owner.input_fingerprint` 是 owner 级缓存的输入身份，按「定义稳定键 + 本次世界 `CheckedSemantics.input_fingerprint`」在**当前会话**重算；物化片段里的那份属于构建期世界，装载时必须覆盖，不能当内容搬运。

安装后的稠密表使用共享不可变前缀与会话追加区，逻辑下标和遍历次序仍等于两段连续拼接；用户追加不复制或改写前缀。名称与导入记录直接共享解码表，当前 `Span` / `SourceTableId` 独立放在会话 overlay 中重建，再由全局下标关联；早期常量、已检查 body、HIR 定义、类型与声明侧表直接共享已验证基底。HIR owner 的大体表共享不可变缓冲，只有 owner 的会话输入指纹逐条重建。内建类型驻留索引随基底建立一次，用户形成的类型只进入会话索引。规范编码始终按前缀后追加区写出同一元素序列，与原来的连续 `Vec` 编码逐字节一致；共享指针、容量和分段边界均不进入内容身份。

目录枚举顺序、线程完成顺序、hash 随机种子和宿主绝对路径不能进入上述身份。若两个不同的规范 `DefPath` 得到相同 `StableDefKey`，编译器必须报告 digest collision 并停止，不能合并定义或靠源码顺序消歧。

## 声明、表达式与模式检查结果

`gugu_gir::bootstrap_with` 在配置、定义收集和导入解析后调用唯一的 `semantics::check`。模型先形成声明签名和透明别名，body checker 再收集数值约束、检查位置和控制流、计算初始化状态与模式覆盖；布局计算消费同一份形成后的类型，不重新扫描 token 推断类型。

版本化结果为 `CheckedSemantics`，由 `TypeCheck` query 序列化（当前版本见[缓存与单态化](monomorphization-cache.md)）。结果包含：

- 每个 active 定义的已类型化表达式表、连续局部槽和模式绑定槽区间；表达式按 arena ID 排序、去重，数值变量必须完成收敛。
- 每个局部槽的规范名称和声明字节范围；闭包捕获及清理路径的重检查可以据此指向同一个源码绑定，HIR 不把语义检查遍历中临时分配的槽编号当作持久绑定身份。
- 模块 const/static 的无环初始化顺序与 Process/Coroutine/OsThread 初始化域，以及函数内 static 的声明和延迟初始化器。
- defer 的注册语句、body、函数出口标记和捕获槽；初始化分析保留“已经注册该 action”的条件路径，不能混入未注册分支。闭包和 `async` 块内注册的动作只保留本层可见的局部槽及真正传入闭包的外层槽，不能把仅在外层名称表中存在的槽带入 HIR。
- 除法、移位、数组和切片边界、UTF-8 边界、浮点转整数与 Unicode scalar 检查。检查引用已求值的表达式；安全模式保留检查，unsafe 的下标操作不登记可省略的边界检查。
- 函数项的模块/FnDecl 身份、全部泛型实例实参和调用签名；只有期望擦除签名时才生成函数句柄。无捕获 callable 的布局直接消费捕获表，使用零大小表示，不分配空环境。
- 闭包与 async 块的 `CapturePlan`，按原始槽编号排序，记录读前置条件、写入、跨协程和体内初始化依赖。函数体有独立 return/loop/try/defer 状态；闭包构造不会改变外层初始化结果，也不会把尚未执行的函数体记入初始化依赖。
- 无期望类型的 async 块若尾值发散且返回变量尚无值约束，将该变量确定为 `Never`；已有显式 return 的值约束仍按普通推断收敛。TypeCheck schema 33 使旧的未收敛结果失效。
- 齐次变参和异构类型包的 `VariadicCall`：类型检查将接收者单独检查并记录剩余实参中的固定前缀。HIR 从实参总数扣去变参尾部长度，点调用的隐式接收者和 trait UFCS 的显式首参都计入固定前缀；`storage` 对齐次尾部记录 `[T; N]`，对异构尾部记录各字段组成的元组，二者都不包含追加的调用点参数。齐次尾部存储必须可被 GC 跟踪，只有后续分析证明无逃逸才可放入栈帧；异构包供单态化逐位置展开，不生成动态类型数组或盒子。
- 静态关联调用和用户操作符的 `Dispatch`：保存函数身份、选中 impl、trait 实例和成员序号与规范成员名、规范化 Self/签名，以及接收者解引用次数和借用调整。操作符表达式的结果不会被误记成 callable 值。
- APIT 的独立匿名类型参数，以及 RPIT/TAIT 的声明身份、完整泛型环境和唯一隐藏类型表。函数实例参数按声明上下文的规范键顺序保存；`Self::关联项` 是由 Self 推导的查找缓存，不作为独立实例参数，避免关联 TAIT 产生伪递归。
- `TypeAdjustment` 记录转换前后的类型及 `Erase`、`Opaque`、`ArrayToSlice` 种类；`impl Trait` 的表示转换不等同于擦除。具体值进入 `dyn Value` 后再进入 `dyn Any` 时，第二层 payload 的类型仍是 `dyn Value`；复制已经形成的 `dyn Any` 不生成新容器。
- 记录字段简写没有独立的 AST 值表达式。HIR 从原局部槽读取转换前的类型，再与声明字段类型共用显式值的调整分类、输出类型和效果标记，不能直接按目标表示读取局部槽。`LowerHir` schema 25 使缺少这些调整的旧 owner 失效。
- 未限定的用户构造器遇到同名局部时走普通值调用，保留实参检查、读取和捕获。直接构造没有单独的 callee 值类型；已有 callee 类型的调用不得因结果类型与同名构造器相符而改写为构造。`TypeCheck` schema 53、`LowerHir` schema 26 使旧的目标选择与错误降级结果失效。
- 对可能是下标调用的末段单实参，解析器把兼有类型和值两种读法的路径保留为表达式路径，包括带括号、字段与嵌套下标的情形。类型位置仍按路径形成类型；值位置的每层下标有独立的 `ExprId`，复用普通下标检查和 HIR 形成。下标自身的 `Index` 或 `Vec` 派发只供取值；只有方法形状的调用头才能改写派发签名并将它用作外层调用目标。`LowerHir` schema 升至 28。
- 表达式路径逐段判定方括号用途，类型路径仍按类型语法解析。遇到 `Lookup[int]::Front[i]` 时只把 `[int]` 绑定到类型头，余下的 `[i]` 交回后缀解析器生成普通下标节点；不把下标藏进末段的泛型参数表。
- 动态 `Dispatch` 保存对象安全接口和成员序号，不携带静态 callable/impl。`Reflection` 保存 `is`、`downcast`、`downcast_copy` 的精确目标类型与符号化 TypeId 操作，恢复类型不得穿透既有接口对象。
- `MemoryOperation` 保存标准内存原语、源/目标类型与按源码求值的实参 ID；`MaybeUninit` 有独立语义类型，不伪装成已初始化的 T。内建类型的项导入与别名先按定义身份恢复规范路径，确保 `LocalArena::new` 等关联入口始终登记原语，用户同名类型不受影响。按位操作的管理属性及大小条件在同一布局模型检查。
- `RuntimeOperation` 保存规范路径登记的 `OwnershipPublish` / `RootPublish`、AST callee ID、收敛后的句柄类型与目标位置/值的实参 ID；位置检查与闭包捕获传播在 body checker 完成。HIR 将其记录为带 `WRITE` effect 的 `Builtin::Runtime`，不把 intrinsic 路径当作普通 callable。旧 TypeCheck schema 缺少此表，必须重算。
- `PlatformOperation` 保存 `std.platform.*` 的固定操作、返回类型与按源码求值的实参 ID。checker 在此层拒绝类型实参、实参个数或类型不符，以及不在 `unsafe` 块内的调用（`E0041`）。HIR 将其记录为 `Builtin::Platform`，effect 由操作自身推导：全部操作带 `UNSAFE`/`FOREIGN`，`wait` 额外带 `SUSPEND`，改变 range 或字状态的操作带 `WRITE`，只读查询带 `READ`。GIR 与 LIR 各有一层 verifier 检查 arity、操作数类型与 provenance，并禁止平台调用进入 `NoSafepointRegion`。旧 TypeCheck schema 缺少此表，必须重算。
- `BorrowCheck` 保存被借用槽的基类型、完整字段/数组投影及目标类型；类型收敛后由统一聚合布局检查最终自然对齐，显式取引用与方法自动借用共用此检查。动态下标只保留步长条件，不重复执行下标表达式。
- `ForeignDefinition` 与 `ForeignCall` 保存 C 声明身份、naked/imported 标志和按调用点优先级形成的 bridge/dirty/leaf 效应。`Linkage` 独立保存函数、static 与全局汇编的符号名、节和 used 状态；两张声明表在缓存命中时对照当前模型验证。
- `AssemblyPlan` 保存求值后的模板、寄存器宽度/方向、输入与输出位置、clobber 位图及 managed/naked/dirty/global 上下文。managed 模板的有限控制流和所有出口的栈增量在前端验证；寄存器值大小由布局检查，机器编码仍属于后端。
- `FormattingPart` 保存闭集格式码、填充/对齐/标志以及固定计数或已解析的 `int` 局部槽；动态 width/precision 经过读取、初始化和捕获检查，不把 `name$` 文本留给后端解析。插值表达式按格式码记录对应语言 trait 的派发。
- `must_use` 保存丢掉 `Option`、`Result` 或 `#[must_use]` 类型、函数和方法返回值的源码范围。`TypeCheck` 47 从选中的 callable 和接口成员标记调用表达式；简单绑定沿用局部槽的读取记录，未读取时只记一次绑定位置。函数值、被同名局部遮蔽的路径或已被外层调用消费的返回值不继承内层调用的标记。无函数体的签名照常记录参数来源，但不把参数槽视为已接收值，也不为通配参数记录丢弃位置。诊断在 lint 级别解析后才发射：默认警告，`deny`/`forbid` 才变成错误。加载标准库时，语言名称 `Formatter` 及格式 trait 参数绑定到 `std.fmt.Formatter` 的名义定义，其 string 字段按普通聚合参与 GC 追踪。无标准库的语义输入仍保留稳定类型键 29 的 8 字节占位语言类型；`Hasher` 保持类型键 30 的非 GC 根位类型。
- 运行时 f-string 在 HIR 形成时展开为普通块：建立 Formatter 局部槽，写入字面量，每个插值保存一次求值的值、设置格式说明并调用已选择的格式 trait，最后 `finish()`。动态计数是正常的局部读取；生成表达式遵守 owner 的父节点先于子节点不变量。GIR / 单态化使用普通调用与派发，不再传递序列化的可变参数 `Format` runtime 调用。

同一 AST 表达式可同时登记自身运算和外层插值的派发；二元运算按 `BinOp` 对应的语言 trait 与成员精确选择，不能取得该节点上的任意派发。checker 与 HIR 使用同一份运算符映射；短路逻辑不选择 trait 派发。

局部槽的存储需求编码为三个位：`ADDRESS_TAKEN`、`CAPTURED`、`CROSS_COROUTINE`。这些位与捕获表一起交给 HIR/GIR 的存储选择；捕获或跨协程槽不能仅因创建它的词法块结束而销毁。分析记录 callable 值在求值时引用的槽，遮蔽或后续函数值赋值不能重新绑定已经形成的闭包环境。

TypeCheck query 在检查过程中只按需读取类型形成所需的常量。普通初始化器的 `EvaluateEarlyComptime` 以已收敛的整数类型为输入，不回读计算中的 TypeCheck；两步都成功后才发布带完整早期值表的 `CheckedSemantics`。

TypeCheck query 输入覆盖规范路径、源码内容、cfg 和稳定名称解析结果。schema verifier 验证后的 `CheckedSemantics` 只用于布局和 HIR 形成，不再作为后端的平行输入。`LowerHir` query 登记真实 TypeCheck 依赖 fingerprint，并加入入口和源码展开上下文；成功结果经完整 HIR verifier 后序列化。当前 schema 为 5：owner 携带显式清理计划表与 `return_plan`，模块类型表在存在定义时 intern `Unit`/`Never`/`Bool`/`Ptr(Unit)`，规范指纹域为 `gugu-validated-hir-v2`；query 只构造、校验并冻结 Module，不再嵌套单态化、late 或全程序分析。缓存命中重新验证 Module、输入身份和规范字节，不能从缓存直接恢复 `Validated` 凭据。失败诊断保存级别、顺序、附注、展开身份及逻辑文件字节范围，并在命中时重绑定当前 `SourceMap`。任何检查失败均中止 BuildIr 及后续产物路径。

条件中的 `let` 由解析器表示为仅含该语句且没有尾表达式的块。`AstArena::condition_part` 为类型检查、常量求值和 HIR lowering 提供同一条件视图，不新增序列化节点。

`TypeCheck` 与 `LowerHir` 的 query 版本独立于 HIR Module schema。comptime evaluator revision 为 54，并进入 registry 摘要，使早期常量及源码宏诊断重算。诊断位置或 lowering 行为变化必须更新对应版本，不能仅依赖用户源码摘要触发失效。

符号 comptime 泛型算术保存加、减、乘、取负、除法与余数的操作数整数位宽和符号性；移位分别保存左右操作数的类型，取反与操作数类型的全 1 位型异或。实例化复用常量求值器的逐步溢出检查、除法与移位实现，错误按同一 `E0047` 规则诊断。类型恢复沿用常量表达式的未定型数值约束，不另建丢失词法上下文的检查器。常量子树在继承的操作数类型中求值；中间常量保存完整 128 位位型，能表示为 `u64` 的非负中间值可以折叠为 `Known(u64)`，只有 `int` 范围内的非负最终值才能作为具体泛型实参发布。HIR 验证器拒绝未知整数位宽，缓存恢复不能将无效位宽交给位型运算。

早期求值器只在整数类型提示已确定时复用检查器的字面量范围判断，越界字面量不能由最终 `in_type` 截断后继续使用。紧贴负号的字面量按完整负幅值校验，保留有符号最小值；没有确定提示的局部值和显式转换实参不被强行设为默认 `int`。
数组长度、重复次数与非符号泛型实参的形成在早期求值边界规范化之前验证实际值；只有明确写出的转换才能先窄化宽整数，已缓存的形状也必须符合非负 `int` 值域。

镜像计划只从冻结 HIR 读取入口、owner 数量和域隔离的 BLAKE3 指纹；原先仅生成 `main -> ReturnUnit` 的 `ir.rs` 已删除。GIR cleanup CFG 已接入；外部桥接执行和汇编机器编码尚未物化。隐藏类型只向布局和单态化揭露，外部调用按声明约束检查；运行时稠密 TypeId 分配属于冻结类型集合，vtable 物化和实际容器分配属于后续 lowering。

关联调用与关联类型、常量共用类型前缀解析：先查作用域里的类型参数，再处理基础类型、预导入类型、名义类型与透明别名。只有调用位置允许给省略实参的名义类型引入新的推断变量；显式实参仍校验数量及类型与 comptime 实参的种类。`TypeCheck` schema 40 使旧的未解析名称诊断失效。

trait 表先收集声明和 impl 头，形成关联类型后再检查方法签名；关联项不泄漏到模块值命名空间。特化使用类型模式包含关系和交集检查，重复参数必须保持相等约束。否定 impl 与肯定 impl 共用选择部分序；泛型调用的 trait 义务在实参推断收敛后验证，失败时保留约束或否定实现的源码位置。关联投影保存 Self、trait 实例和成员名称的完整身份，不能仅以短名称等同两个投影。

语言认识的 `Index`、复合赋值、`Try`、`IntoIter` 和 `Iter` 使用同一接口表；`?` 保留 operand 的 `branch` 与目标的 `from_error` 派发，`try` 正常出口保留 `from_value` 派发。用户 `IntoIter` 的关联迭代器必须实现 `Iter`，两侧 `Item` 投影必须一致；具名泛型、APIT 与不透明返回约束共用关联义务闭包。关联常量与数组长度共用类型模型中的常量求值路径；具体值保留类型，并在特化检查中比较求值结果而不是源码拼写。

内建 `Option` / `Result` 的 `try` 不登记自定义 `from_value` 派发；GIR 正常出口必须以块值为载荷构造成功变体，不能直接把载荷复制到出口聚合槽。自定义 `Try` 仍调用 HIR 登记的 `from_value`。

### TypeCheck schema verifier 规则

`CheckedSemantics::verify` 是 TypeCheck 结果的 schema verifier：首次产出（`checker::check` 返回前）与 query 缓存恢复（反序列化 payload 之后）两条路径都必须通过。任一检查失败统一映射为 `InvalidType`（`E0038`），且不进入布局与 HIR 形成。检查按下列分组进行，顺序与实现一致：

1. `foreign_definitions` 与 `linkage` 必须与当前模型中的 C 声明、链接名与 used 状态逐项一致。
2. `hidden_types` 必须与 opaque 定义一一对应：需要隐藏类型的 opaque 必须有条目，其它必须为空；条目本身必须 formed，且在该 opaque 上下文中没有未绑定类型变量。
3. 每个 body 的定义必须落在 active item 上；`expressions` 按 `ExprId` 严格递增、下标在表达式 arena 内且类型 formed；`slots` 类型 formed；`slot_storage` 与 `slot_origins` 与槽等长，origin 区间不越过文件 EOF，storage 只允许 `ADDRESS_TAKEN`、`CAPTURED`、`CROSS_COROUTINE` 三位。
4. `borrow_checks` 的表达式下标必须在 arena 内，base 与 target 类型必须 formed。
5. `memory_operations` 的 expression、value、result 必须 formed，全部实参是合法表达式下标。
6. `runtime_operations` 的 expression 下标与 ty 必须合法，实参恰好 2 个且都是合法表达式下标。
7. `platform_operations` 的 expression 下标与 ty 必须合法，实参数等于该操作登记的 `kind.value_arguments()`。
8. `adjustments` 的 source 与 target 必须 formed 且互异，种类必须与类型形状匹配：`Erase` 目标为 `dyn` 或函数类型、`Opaque` 目标为 opaque、`ArrayToSlice` 从数组到切片。
9. `formatting` 的 part 必须是该表达式的 f-string 插值片段；固定计数不得超过 `i64::MAX`，槽计数必须解析到 `int`（signed、64 位）槽。
10. `reflections` 的 expression 下标必须在 arena 内；`Is`/`Downcast`/`DowncastCopy`/`TypeId` 的目标类型必须 formed 且不是 `never` 或 `MaybeUninit`。
11. `dispatches` 的 expression、self_ty 与 signature 必须合法且 signature 是函数类型；动态派发不得携带 callable/implementation，且 self_ty 必须是包含该 interface 的 `dyn`；静态 callable 必须解析到存在的函数定义，implementation 必须是否定标志为假的 impl；interface 的参数个数与成员下标必须合法。
12. `captures` 的 signature 必须是函数类型，expression 节点种类必须与 function/coroutine 标志一致；依赖项必须 active；捕获槽必须在槽范围内严格递增，并分别带 `CAPTURED`（协程计划还须 `CROSS_COROUTINE`）。
13. `variadic_calls` 的 `fixed_count` 不得超过实参数目，element 必须 formed，callee 与实参都必须是表达式表内的下标；异构包 element 必须是长度等于尾部实参数目的元组。
14. `patterns` 的 pattern 下标必须在 arena 内、类型 formed，`bound_slots` 区间必须落在槽范围内。
15. `local_statics` 的 statement 必须是 initializer 一致的 static 声明项，类型必须 formed。
16. `cleanup` 的 statement 必须是 body 与函数出口标记一致的 defer，捕获槽必须在槽范围内。
17. `runtime_checks` 的 expression 必须出现在表达式表中；除法与移位检查的类型必须是 8/16/32/64/128 位精确宽度整数。
18. `initialization` 的定义必须 active，`const` 只对应 `Constant` 初始化域，`static` 只对应 `Process`/`Coroutine`/`OsThread`。

## HIR

### owner 与节点表示

匿名 owner 先在同一文件、同一次展开中找最内层的外围声明。片段里没有外围声明时，沿展开记录逐层回到调用点再查找，不跳过中间生成的闭包。跨展开的稳定键在父键、种类和本地字节范围之外，还记录到父 owner 为止的各层调用区间，区分同一父级下产生相同片段的不同调用。键不依赖会话文件号或展开编号；声明自身的位置仍指向生成文本。

每个具名函数、闭包、async 块、常量求值体、模块或局部 static 初始化体、带默认实现的 trait 项和全局汇编都有独立 owner。owner 保存连续的表达式、语句、模式、局部绑定和作用域 arena：

```text
HirOwner {
    def: DefId,
    params: HirRange<PatId>,
    body: ExprId,
    exprs: Arena<HirExpr>,
    stmts: Arena<HirStmt>,
    patterns: Arena<HirPattern>,
    scopes: Arena<HirScope>,
}
```

HIR 表达式按确定性的父先子后顺序分配 owner-local `ExprId`；关联变长子项使用连续索引池。父子关系、词法作用域和控制流目标都使用 owner-local 稠密 ID。跨 owner 的定义引用使用 `DefId`；捕获来源必须同时保存父 owner 的 `DefId` 和它的 `LocalId`，不能单独保存另一 owner 的局部编号。

模块级 HIR 另存定义签名、泛型参数、where 约束、字段/变体、trait 项和 impl 头。函数体不会内嵌到调用者 HIR，内联只在单态化 GIR 上发生。定义的 obligation 按声明所在的完整类型参数作用域形成：方法自己的 trait 约束与 `Fn` 可调用约束可以引用外围 impl / trait 的类型参数和 `Self`（例如 `fn with_ref[R, F: Fn(&V) R]` 里的 `V`），同名时方法参数覆盖外围参数。

### 名称解析结果

每个 HIR 路径必须解析为封闭的 `Res` 枚举：

- `Def(DefId)`；
- `Local(LocalBindingId)`；
- `Primitive(PrimitiveId)`；
- `Builtin(BuiltinId)`；
- `Associated { definition, self_ty, interface }`。

成功 HIR 的 `Res` 不提供错误占位分支。方法、操作符、下标、调用和关联项的最终选择不以字符串保存。它们记录选中的 `DefId`、内建操作编号或 `dyn` 成员槽；trait 选择记录具体 impl、规范化 Self/签名、泛型实参和接口实例。接收者解引用、自动借用及 UFCS 是否隐含接收者单独记录，后续阶段不得重新按名字搜索一次。

### 语法归一化

HIR 保留对诊断有价值的 `if`、`match`、循环、`try`、`async`、`select`、模式和 `defer` 结构，但消除以下纯语法差异：

| AST 形式 | HIR 表示 |
|----------|----------|
| 表达式体函数 | 与块体相同的单表达式 body |
| 复合赋值 | 单次求值 place、封闭运算符及已选择派发，保留写回目标 |
| 方法调用 | 已固定目标与接收者调整的 `Call` |
| 用户类型下标 | 带已选择 `Index::index` / `index_set` 派发的 `Index` |
| 标准库 Vec 下标 | 按内建模块与名义定义身份选择 Vec 私有固有读写方法的 `Index`；不要求 `Index` trait |
| `for pattern in value` | 保留单次迭代源、模式和 body 的 `For`，携带 `into_iter` / `next` 派发 |
| `expr?` | `HirTryExit { operand, branch_slot, from_error_slot, target }`；槽位与结果规则只引用 [`Try` 规范](../spec/traits.md#try)。内建 `Option` 的失败出口构造 `None`，不投影空变体；内建 `Result` 的失败出口构造 `Err`。 |
| 字符串插值 | 按源码顺序保存解码文本、类型化值和结构化 FormatSpec；动态计数是 int 读取节点 |
| `if let`、`while let`、let 链 | 共享被匹配临时槽的条件/模式节点 |
| 参数位置 `impl Trait` | 独立隐式类型参数 |
| 返回位置 `impl Trait` | owner 下的独立 opaque 定义 |

Vec 的下标选择只接受来自内建 `std.vec` 模块的 `Vec` 定义；用户同名类型仍走自己的 `Index` 契约。安全下标选择有越界检查的私有固有方法，unsafe 下标选择省略边界检查的方法；这些方法不作为用户可调用的标准库 API。二者都复用现有 Vec 索引页与更新路径，保持共享身份和迭代快照；GIR 统一消费已选择的读写派发，不暴露底层页地址。复合赋值在同一接收者、下标上读取一次，再执行运算和写回。

`TypeCheck` 46 为 Vec 元素的内联字段、元组和定长数组投影赋值同时选择读、写派发，不为用户 `Index` 或经过引用的投影合成额外调用。`BuildGenericGir` 44 在求值每级下标时保存当前位置；内层下标可能替换整项，复合赋值在所有下标确定后才取旧字段。提交时重新取得同一逻辑槽的当前元素，只合入本次写入的投影，再用所选方法写回。重新取得元素不重新执行接收者和下标表达式。

`async`、`select` 和 `defer` 在 HIR中保留专用节点，并各自携带由[表达式规范](../spec/expressions.md)生成的一次求值、出口和提交/cleanup计划；GIR只能消费该计划，不能按节点名重新解释随机、公平、取消或展开语义。

字符串转义、字节字符串的单字节 `\xHH` 与 Unicode UTF-8 编码、f-string 的双花括号都在此边界解码。格式能力用闭集格式种类携带，不把格式字符串交给 GIR 重解析；标准库格式 trait 执行与 builder lowering 尚未物化。

## 语义检查输出

body checker 在 `NameResolution` 完成后消费配置视图。每个函数 owner 建立独立的局部槽表：遮蔽分配新槽，分支状态按所有可达前驱求交，未初始化槽不能作为读操作数。表达式检查产出唯一 `Ty`，对 `never` 采用合流规则；place 检查与赋值定位共享同一接收者和下标求值。

丢弃位置的 `if` 保留各分支表达式的真实类型，不统一其尾值类型；`if` 节点自身在可达合流时记为 `Unit`，全部出口发散时记为 `Never`。分支状态仍按可达前驱合并，后续 lowering 消费节点结果类型决定是否保留分支尾值。

模式检查先生成绑定计划，再执行构造器/标量区间覆盖矩阵。守卫不贡献覆盖，or 模式必须拥有相同绑定集合和类型；覆盖矩阵只拆分边界区间和构造器，不枚举无限标量域。检查失败通过 `Diagnostic` 返回，失败的语义结果不能进入后续 lowering。

### 类型与调整侧表

HIR 节点本体不复制完整类型。每个 owner 的 `expression_inputs` 与 `expression_types` 是与表达式 arena 等长的稠密 `Vec<TypeId>`，分别保存调整前、后的表示；模式和局部绑定只保存 interned `TypeId`。例如结构体先构造再擦除到 `dyn Any` 时，字段检查读取源结构体类型，不能误用擦除后的接口类型。

表达式的 `adjustments: Range<u32>` 指向 owner 级连续池。调整闭集为 `Dereference`、`ArrayToSlice`、`NeverTo`、`Erase`、`Opaque`、`Instantiate`；verifier 从输入类型逐步验证调整并要求最终结果等于输出类型。方法自动借用和解引用次数保存在选中派发中，不复制成另一套类型推断。池和索引必须在 `u32` 上界内，任意合法多层引用不受固定深度限制。

派发、捕获、变参、借用约束、外部调用效应、运行时检查、清理和汇编分别保存在 owner 级连续表。调用参数、模式子项、匹配臂、格式片段与退出作用域链使用范围引用共享池，后续阶段不必重新访问 AST。

`Effects` 的 8 个 compiler 布尔标志使用零分配 `u32` 位掩码，固定为 `PANIC`、`ALLOCATE`、`SAFEPOINT`、`SUSPEND`、`READ`、`WRITE`、`FOREIGN` 和 `UNSAFE`。构造时以 `debug_assert!` 验证已知位，冻结时再次检查。`ForeignCall` 另存调用表达式与已选择的 bridge/dirty/leaf 效应和 leaf stack budget；普通/dirty bridge 携带交接所需 safepoint/suspend，leaf 不因外调本身添加这两个标志。这些是后续 GIR 消费的操作事实，不是用户可观察的效果类型系统。

### 捕获计划

每个闭包/async owner 的 `Capture` 保存环境局部槽、直接父 owner、父局部槽，以及读前置条件、写入和跨协程标志。来源按源码绑定身份归并，遮蔽创建独立局部槽；递归闭包先建立绑定再形成初始化器，因此可以引用自己的槽。冻结校验要求来源 owner 恰为定义父级，来源槽存在且类型一致。

同一清理块在注册与各条退出路径上可能重复定型。闭包调用对同一源码绑定的读前置条件按名称和完整源码位置（含展开上下文）归并，使用本轮检查对应的槽。检查过程分配的旧槽不构成额外的初始化要求，也不能用旧槽上的赋值证明当前槽已初始化。

当前 HIR 按共享根槽记录捕获，保留同一绑定的别名语义；投影分拆与物理环境字段布局属于后续存储选择。只读格式计数同样进入捕获表，不能因它只出现在格式说明里而漏记。

HIR只固定哪些源码位置必须共享及其访问摘要，不决定 stack/heap或把只读值复制进环境。`EscapeAndPlacement`依据该计划选择 direct value、parent-environment projection或 shared slot；无论选择什么，都必须满足[函数与闭包](../spec/functions.md#capture-semantics)这一唯一公开语义。

GIR 在捕获绑定的动态声明点发射 `StorageLive`，由 LIR 在该点分配新的 cell；闭包环境继续引用创建时取得的 cell。普通 `let` 的分配先于初始化表达式，以保留递归闭包的自身绑定；循环、条件与匹配模式在各自的绑定路径分配。or-pattern 的各备选共享同一组绑定 ID，因此只从一个备选收集槽，不能重复激活。range `for` 使用独立的内部游标，在每轮进入循环体时写入新的模式绑定，推进游标不得改写已捕获的迭代值。捕获自父环境的槽和参数保持入口绑定。

### 清理计划

每个 owner 保存两张连续表 `cleanup_plans: Vec<CleanupPlan>` 与 `cleanup_actions: Vec<CleanupAction>`，为每个控制流出口给出按[表达式规范](../spec/expressions.md#return-loop-exit-defer)排好序的动作序列。GIR 只能消费这些计划，不得按 `return`、panic 或循环种类重新推导动作：

```text
CleanupPlan { exit: ExitKind, actions: Range<u32>, destination: Option<ScopeId> }
ExitKind = Return | Break(ScopeId) | Continue(ScopeId) | Try(ScopeId) | BlockEnd(ScopeId) | Unwind(ScopeId)
CleanupAction = Action { cleanup: u32, guard: Registration } | DrainChain { until: Option<u32> }
Registration = Static | Flag | Chain
```

- owner 另存 `return_plan`：函数体正常落到末尾时与显式 `return` 共用同一 `ExitKind::Return` 计划。冻结 verifier 要求该字段引用 `Return` 计划。
- `Exit`/`TryExit` 节点携带 `plan`，`Block` 节点在其作用域注册过块 defer 时携带 `end_plan`，每个 `Scope` 携带进入时的 `unwind_plan`，每个 `Cleanup` 注册携带注册完成后立即生效的 `unwind_plan`。每个 `Expression` 与 `Statement` 另存其具体执行点的 `unwind_plan`，包含此前已注册且仍属退出作用域链的动作；GIR 调用、检查和局部 static 初始化只消费该快照。构造器按稠密 scope 编号缓存最近的 `(已注册数, plan)`，同一注册状态复用计划；函数作用域的入口 `Unwind` 计划固定为编号 0。
- 格式化字符串展开出的 `Block` 使用独立的块作用域；其正常出口不消费外围块的 defer，异常出口仍沿父作用域链执行已注册动作。`LowerHir` schema 20 使共用外围清理作用域的旧结果失效。
- 动作序列先列出块 defer：沿出口的作用域链由内向外，每个作用域内按后注册先执行，只包含出口点之前已经注册的 action。`Break`/`Try`/`BlockEnd`/`Continue` 计划只含块 defer；`Return` 与 `Unwind` 计划随后列出函数出口 defer。
- `defer ret` 块内的 `Unwind` 计划保留实际的源作用域，但不再沿外层块链收集已结束的普通动作。它仍包含更早注册的函数出口动作。该规则只作用于延后执行的块，不作用于注册语句或调用形式的实参。
- `defer ret` 的注册表示由注册点到函数作用域之间的控制结构决定：只有 Block 作用域时为 `Static`（到达出口必然已注册）；含 Branch 或 Try 时为 `Flag`（出口按运行时注册标志守卫）；含 Loop 时为 `Chain`（每轮注册一次，出口按每帧 defer 链 LIFO 消费）。块 defer 始终是 `Static`。
- owner 存在 `Chain` 站点时，`Return`/`Unwind` 计划在每个 `Static`/`Flag` 站点前放置 `DrainChain { until: Some(站点) }`，消费比该站点注册更晚的链记录，末尾以 `DrainChain { until: None }` 消费到链底；未注册的 `Flag` 站点没有 mark，对应的消费直接到链底。没有链站点的 owner 不出现 `DrainChain`。
- `destination` 是计划执行完毕后控制到达的作用域：`Return`/`Unwind` 为 `None`，`Continue(s)` 为 `s`，`Break(s)`/`Try(s)`/`BlockEnd(s)` 为 `s` 的父作用域。

计划在 owner 全部注册已知后统一物化，因此文本上晚于出口、但可能通过外层循环先执行的链站点也能被出口消费。冻结 verifier 重新计算每个注册的表示、检查每个出口节点引用的计划种类与目标一致、块动作只属于出口作用域链并保持由内向外顺序、函数出口段的站点顺序与链消费配对正确，任何差异都是内部错误。

### 类型检查顺序

类型检查按定义依赖 SCC 运行：

1. 验证签名和类型形成；
2. 建立 owner-local 类型变量和约束；
3. 解析固有项、trait、关联类型和特化；
4. 求解表达式、模式与返回/错误出口类型；
5. 固定闭包捕获方式和 `impl Trait` 隐藏类型；
6. 运行穷尽性、确定初始化、place 和 unsafe 检查；
7. 规范化所有投影并冻结 `TypeckResults`。

同一 SCC 中只允许函数/trait 签名先声明后检查函数体。需要一个常量值才能形成类型的环、关联类型无法规范化的环以及 impl 选择自依赖都是编译错误。错误恢复用的 `TyId::ERROR` 不能成为成功 query 的输出或缓存键。

## HIR 冻结条件

`Module::verify` 独立检查源范围与展开链、定义稳定键唯一与 owner 下标递增、无环父关系、类型/声明引用、owner 与所有侧表索引、表达式前向子边和可达性、构造器字段域、捕获来源、类型调整链及控制流出口的完整清理作用域链。`Validated` 的字段私有，唯一构造入口只对 frontend 可见；它持有不可变 `Arc<Module>` 和规范序列化指纹，backend 接口只接受 `&Validated`。

一个 owner 只有同时满足适用阶段的以下条件才可以冻结并交给 GIR；EarlyConst、源码宏、LateConst 的专用条件在对应阶段接入同一门禁：

- 不含 `Res::Error`、错误类型或未求解类型变量；
- 所有路径、调用、操作符、关联项和 impl 已唯一选择；
- 所有早期 comptime 实参、数组长度、判别值和布局属性已求值；每个 late 表达式已经验证并归一化为稳定 `LateConstKey`；
- 每个控制流出口对应确定的作用域清理链，并引用一个已物化的 `CleanupPlan`；
- 每个读取 place 在该点确定初始化，所有 unsafe 操作位于合法边界；
- `async` 捕获、跨 suspend 活跃值和 `select` 分支载荷已经固定；
- owner 的稳定输入摘要已经计算，且不含 session-local 数字 ID。

冻结后的 HIR 与侧表不可修改。late comptime 通过独立结果表解析 `LateConstKey`，不回写 HIR；优化、资源动作展开、协程 lowering、逃逸分析和布局选择都属于后续 GIR/LIR 阶段。

## `track_caller` 隐藏位置实参

隐藏位置参数没有 checker 源码槽，但仍占用 HIR `LocalId`：`local_sources` 必须与 `Owner::locals` 等长，并为每个隐藏参数登记 `None`。源码局部值按其 HIR local 查回 checker 槽，不能因隐藏参数插入而错位。

`Definition::track_caller` 由 identity 阶段从 `#[track_caller]` 项属性登记。HIR body 构建在 `parameters()` 末尾为 track_caller owner 追加三个隐藏形参（`__caller_location_file: string`、`__caller_location_line/column: int`），作为普通参数 local 进入签名——GIR `signature()`/`allocate_locals` 与 LIR 调用参数传递因此无需专用通道。对 track_caller callee 的直接调用（`CallTarget::Value` 且 callee 是 `Resolved(Def)`）或派发调用（`dispatch.function`）在实参表末尾追加三元组：调用方自身是 track_caller 时转发自身隐藏形参（`Resolved(Local)`），否则折叠为 callee 表达式 span 的字面量常量。`std.src.caller()` 经 `SourceField::Caller` 在普通体内折叠为常量 `Location`，在 track_caller 体内构造隐藏形参的 `Location` 聚合。`#[track_caller]` 函数物化为函数值被拒（`instantiate_callable` 比较函数路径或方法派发的表达式编号与当前调用的 `callee`，不会把直接调用权限传给子表达式或独立的 `TypeApp`），因为指针/取址无法转述隐藏实参。`InstantiateGir` 在 trait 实现闭合后核对方法的隐藏参数契约，拒绝缺少位置实参的派发，也不准把带位置的方法放入 vtable。

LIR 的 `Panic` 运行时入口固定接收消息和文件各自的地址及长度，再接收行、列。隐藏 `file` 在普通调用中若按地址传递，转发到 `Panic` 时必须解开为两个字符串车道；不能把这一间接地址直接当作文件字节地址。

## 诊断与确定性

阶段可以并行处理 owner，但最终诊断按规范路径、起始字节、结束字节、诊断代码和稳定定义键排序。相同位置的主诊断先于附注和建议。类型变量编号、hash 表遍历、线程完成顺序不能出现在用户诊断、HIR dump 或持久摘要中。

类型形成必须显式携带当前 AST 类型或路径的 span；递归形成子类型时直接传播子节点诊断，不用外层类型范围覆盖。泛型实参数量、种类和 trait 路径错误在使用节点发射，数组长度错误指向长度表达式，声明中的非法 comptime 参数类型指向该类型节点。尝试把泛型路径解释为常量失败时保留原先的类型诊断，不能重新制造文件末尾诊断。常量类型推断错误指向出错表达式或数组元素；常量初始化循环指向参与循环的声明。调用约束使用调用表达式或其 callee 路径的 span，不能泄露标准库声明或模块末尾位置。

调试 dump 使用 owner 的 `DefPath`、`LocalHirId` 和规范化类型文本；默认不打印裸 `DefId`、`TyId` 或地址。dump 只用于实现检查，不进入编译 action 的可观察输出摘要。

## 与后续阶段的契约

HIR 向后续阶段只提供：冻结的定义签名、owner body、类型/调整/impl 选择、早期 comptime 值、`LateConstKey`、控制流作用域和稳定输入摘要。GIR 构造器不能读取 token 文本重新推断语义，也不能绕过 HIR 重新执行名称解析；late 值只能从对应 `TypeUniverseKey` 的不可变结果表读取。具体控制流、资源管理、GC 与调度 intrinsic 见 [GIR 与 LIR](gir-lir.md)。

## 参考实现资料

本章借鉴 Rust 编译器的 AST/HIR owner 分层、稠密索引和 query 边界，以及 Go 编译器按 package 固定输入、在 SSA 前完成类型检查的做法；Gugu 的节点种类和 lowering 仍由自己的语言规范决定：

- [Rust 编译器开发指南：编译器总览](https://rustc-dev-guide.rust-lang.org/overview.html)
- [Rust 编译器开发指南：HIR](https://rustc-dev-guide.rust-lang.org/hir.html)
- [Go 编译器源码说明](https://go.dev/src/cmd/compile/README)
