# runtime precomputed summary 与 proof identity

当前 build-time runtime artifact 固化源码与接口摘要，并未保存 runtime SCC 的预计算 `FunctionSummary`。用户 action 对按实际需求可达的 runtime 与用户函数一起求解摘要；独立 record-only 类型目录不产生分析节点。高阶或 indirect callback 保持 conservative summary，不能因 artifact 命中而收紧未知效果。

跨编译 proof 不使用 `DefId`、`ExprId`、`TypeId` 或 owner index。稳定身份由 `StableDefKey`、body fingerprint、规范 `StableExprPath` 与 `CheckKind` 组成；artifact/source/schema、analysis policy、target descriptor 或 compiler identity 任一改变都会使 summary/action key 失效。当前编译的 dense owner/instance index 只服务本次 session。

# comptime 与抽象分析

本章规定官方编译器如何执行值 comptime、源码 comptime 宏以及面向未知运行时值的抽象分析。语言程序的合法性和可观察语义仍由 [`spec/`](../spec/overview.md) 规定；本章固定前端、query、HIR/GIR 优化器之间的内部边界。

## 权威边界

[编译期执行](../spec/comptime.md)规定 comptime 脚本、源码宏、解析结果、资源边界和展开预算；[程序与编译模型](../spec/program-model.md)规定闭世界输入与可达性；[AST 与 HIR](ast-hir.md)规定源码宏节点、展开轮次和 `Span`；[GIR 与 LIR](gir-lir.md)规定优化 pass 和 verifier。本章不允许实现用“更聪明的解释”改变这些语义。

## 四个执行域

编译器必须把四种不同的问题分开：

| 执行域 | 值域 | 主要结果 |
|---|---|---|
| `EarlyConst` | 精确的早期 comptime 值 | `ConstId`、布局参数、特化输入 |
| `SourceExpand` | 脚本状态与已解析源码片段 | `ParsedSource`、`ExpansionRecord` |
| `LateConst` | 冻结 type universe 上的受限精确值 | late 标量与 `TypeId` 重定位值 |
| `AbstractAnalysis` | 范围、关系、别名、内存版本、效果和路径事实 | 证明事实、函数摘要、lint 输入 |

`EarlyConst` 和 `LateConst` 只回答“这些输入的确切结果是什么”；它们不能通过执行一次具体
路径证明未知运行时输入的安全性。`LateConst` 只能读取已经冻结的 type universe，不能
形成类型、展开源码或改变可达图。`AbstractAnalysis` 不能伪造具体常量，也不能把
`unknown` 当成 `true`。类型推断仍是约束求解，trait/impl 选择仍由类型系统决定；分析
结果只在这些语义选择完成后被消费。

四个域可以共享 HIR/GIR 的节点语义、源范围和调用图，但不共享可变求值状态。一个域的
缓存结果不能被另一个域解释成不同的值。

## comptime evaluator

用于类型的普通 `comptime n: int` 参数持有模块、函数和参数位置限定的 const 身份。
类型形成把该身份用于符号数组长度；调用检查从已检查的常量实参绑定身份，并代入签名和返回类型。
HIR 携带 const 参数身份，mono 复用常量实参编码区分实例，不把运行时参数槽身份当作常量值。
早期解释器为待逐元素初始化的局部数组保留元素槽；正常类型检查仍负责证明完整初始化。

早期常量类型形成与求值分别维护词法局部栈：块的尾表达式消费该块已声明的局部类型，
离开嵌套块后恢复外层绑定；进入另一常量初始化器时清空局部类型环境，并保留常量依赖链以诊断循环。
空元组表达式产生规范 `Unit` 常量，空块、空元组解构及模式匹配使用同一表示；GIR 物化不接受以空聚合冒充 unit。

### 输入与表示

`EarlyConst` 接收已解析的 owner、规范化类型、已知实参、目标配置和显式编译输入；
`LateConst` 另接收冻结后的 `TypeUniverseKey`，且只求值前端已登记的 late 常量闭包。两者
执行 typed HIR 的语义，或者执行由 typed HIR 一次性降低出的受限 evaluator view；
generic GIR 和 LIR 不能成为 comptime 语义的第二个来源。

每次求值具有不可变输入和独立状态：

```text
ConstEvalState {
    domain: EarlyConst | SourceExpand | LateConst,
    call_key: StableDefinitionKey + canonical arguments,
    type_universe: None | TypeUniverseKey,
    locals: dense local slots,
    comptime_heap: isolated heap graph,
    dependencies: sorted input/query keys,
    fuel: remaining evaluation steps,
    memory: remaining comptime bytes,
}
```

局部槽和 comptime heap 只在本次求值中存在。值离开 evaluator 前必须归一化为规范
`ConstValue`；早期结果由 interner 得到 `ConstId`，late 结果写入以稳定 `LateConstKey` 索引的
不可变结果表。原始指针、宿主地址、运行时句柄、活动 resource lease 和指向 comptime heap
的引用不能进入结果。

早期结果表按 `(module, item, expr)` 严格递增。项级初始化器的 `expr` 为 `u32::MAX`，形状表达式的
`item` 为 `u32::MAX`。HIR 查询形状表达式、GIR 物化项值时都按完整键查找。先用共享前缀的末键
确定目标属于前缀还是追加区，再只查这一段；短段直接顺序比较，较长的段使用二分查找。
两段不合并复制，也不为每次读取重建索引。

所有 comptime 域必须使用与运行时相同的值传递、COW string、模式、`defer`、panic 和
溢出语义，但只允许规范规定的确定性子集。禁止的操作在执行点产生带展开链或调用链的
编译错误，不得伪造空值继续下游。

早期求值分为类型形成请求和普通值级求值。检查器按需取得数组长度、重复次数和范围端点。
如果形成类型需要先执行带未标注局部绑定或浮点字面量的函数或常量块，沿用同一检查器收敛该请求内
的数值约束。若形参的数组长度又引用求解中的常量，临时检查器保留其符号形状，
不从实参数组推断长度。常规检查仍须形成并验证完整签名。
仅在当前检查内复用已解决的请求，正在求解的请求再次依赖自身时报循环。普通初始化器
和显式 `comptime` 块等检查器完成类型推断后再执行。冷编译与缓存恢复都按模块和
表达式编号从 `CheckedBody` 重建整数位宽和浮点精度，词法线索只在没有检查结果时补充信息。
求值器在读取 `f32` 字面量时即转为 binary32，后续运算不保留额外的 binary64 精度。

早期与源码宏 evaluator 的 revision 为 **51**。标量类型构造在普通函数查找前解析目标类型，
使用同一目标类型完成常量类型推断、整数截断与浮点宽度转换；浮点转整数与 char 构造
执行范围检查，类型别名遵循词法遮蔽。整数转浮点复用源表达式的类型推断，局部引用
从所在词法声明恢复类型，按无符号源类型解释 `u128` 位型。函数及常量初始化各自隔离词法帧，
复用统一字面量解码；控制流出口通过结构化结果逐层传播，不使用可被父表达式覆盖的
可变退出标志。确定性 heap 账本为聚合/装箱槽固定计 64 字节，并递归累计其动态负载；
复制、repeat、拼接与插值均在分配或增长前记账。字符串切片先按接收者、起点、终点的顺序求值，再检查字节范围和 UTF-8 边界；复制结果前按其实际字节数记账。

点分路径和括号表达式共用内建方法求值。路径的最后一段是方法名；阶段判定先按词法绑定或模块常量确定根类型，再沿接收者的可见字段投影，只有 `TypeId` 的 `as_int` 才引入冻结依赖。括号表达式及序比较的操作数也要从词法上下文恢复局部绑定和形参类型。`name` 直接读取符号类型，`as_int` 不在早期构造数值。调用诊断先区分接收者类型，不把普通记录的方法误报成 `TypeId` 或内建 `len` 的参数错误。

固定数组的模式绑定从数组类型取得元素类型和具名中段长度。先检查长度和两端子模式；只有具名中段需要按槽与动态负载计入 heap 账本，再复制剩余区间。

未标注类型的模块常量按初始化表达式编号索引。形成其它类型时若需要其类型，按需检查该项并使用已实例化的根表达式类型；只复用收敛的类型，不提前发布常量值。完整检查和缓存命中从 `CheckedBody` 重建同一索引，并将根类型和数值位宽一起计入早期求值的输入摘要。

收集 EarlyConst 时，模块级 `const` 初始化失败直接返回求值器的诊断，不以缺少表项的状态交给 GIR。依赖 late 值的初始化仍由 late 求值；静态槽和关联项保留各自的处理路径。

构造检查、常量求值和阶段遍历通过 `ParsedModule.active_field_exprs` 读取初始化列表。按 `field_exprs` 中的绝对位置过滤，避免把声明字段的配置位误用于初始化字段；只有启用的简写字段才去查询同名绑定。

数组、元组和普通调用共用 `ParsedModule.active_exprs`：原表达式 ID 用于查配置，过滤后的相对位置用于选择元素或形参的类型提示。阶段遍历、常量类型证据和求值都不读取已删除的表达式；列表的存储预算在求值之前按活动项数计入。

常量 `match` 的分支选择、类型证据、词法绑定恢复和阶段判定使用同一份配置后的分支序列。先按原分支区间和下标取得配置位，再读取活动分支的模式、守卫和分支体。

块类型推断、词法绑定恢复、late 依赖扫描和早期执行按原语句 ID 读取同一份 `cfg` 结果，不遍历被删除的语句。形参按原始区间下标过滤后再与实参配对；推断和词法回查使用同一序列。

早期与晚期的数组循环沿用相应求值器的局部槽投影，先固定下标再读取元素。局部数组只复制本轮读取的元素，临时数组直接消费已求值的元素；一轮结束不保留指向求值帧内部的引用。早期词法类型恢复从数组元素类型投影循环模式，晚期使用冻结的数组形状。

数组的下标检查共用同一判定，失败时才从下标表达式重建诊断位置。早期局部投影保存已经求出的下标和源码范围，晚期使用冻结的 HIR 位置。字段投影、类型错误和下标表达式自身的诊断不改写为数组越界。

常量循环、循环绑定的词法类型恢复和数组初始化判定共用范围语法识别。只剥去整个区间外的括号，保留两个端点的原始表达式编号与位置，不能把普通的 Range 值当作字面范围。

早期条件链在每次条件判断时建立一帧，按顺序短路，成功后在同一帧内求值分支或循环体。恢复局部类型时只从已完成的条件段投影，不把名字带入初始化器或失败分支。

早期 `let-else` 与或模式共用当前帧的绑定检查点。只在匹配成功时保留新增名字；否则截断追加的绑定，不回滚已有槽的值，也不重复执行初始化器。

早期 `match` 只对被匹配值求值一次。模式、守卫与臂体共用一层局部帧，守卫中的名字按该臂模式绑定查找；匹配失败、守卫为假、正常返回及错误出口都离开这一帧，外部槽的写入仍有效。

推断省略注解的常量声明和恢复局部绑定时，分支与数组元素共用一次结构化的类型合并，区分未定型数值和显式 `int`、`f64`，最后才为仍未约束的整数选用默认类型。模式绑定按所在分支从被匹配值投影，避免外层同名变量干扰。移位等需要上下文时优先使用声明，再按需查询同组表达式的类型；同次数组求值内复用这次查询，不执行其他分支。整数比较只合并操作数约束，结果仍为 `bool`；异构数组的诊断定位到首个不匹配的元素。空数组在长度检查通过后才从同组取得元素类型；若仍无约束，就在原 `[]` 处报告错误。

早期整数字面量复用类型检查器的 `u128` 幅值解码；`ConstantValue::Int` 的 `i128` 仅承载位型。负号直接修饰幅值为 2 的 127 次方的字面量时，可表示 `i128` 最小值；对已求出的最小值再取负仍报告溢出。早晚阶段的加、减、乘在操作数位宽内解释输入，先检查 128 位运算，再检查结果能否无损回到源位宽。早期按当前求值内的模块与操作数位置缓存已确定的整数位宽，不缓存值或失败；复合赋值复用这一路径。

早期一元整数运算沿相同的类型线索读取已确定的操作数类型，未定型的组合继承上下文；
无符号取负在运算前报告类型诊断，紧贴负号的字面量仍单独检查其幅值；以整数位型承载的 `char`
仍不能参与取负或按位取反。按位取反立即规范化为
操作数的位宽，不把宿主 `i128` 的符号扩展传给后续转换。符号泛型实参复用既有的带位宽减法表示取负，
取反编码为与操作数类型全 1 位型的异或；未改变 `ArrayLength` 或 `ConstOp` 的编码形态。
为判定泛型实参的参数依赖，语义模型在模块首次有 comptime 参数查询时才索引该模块的单段路径表达式，
保存表达式与名称编号，按文件、展开编号和起始位置排序。后续查询二分定位候选范围，仍用原有的
范围包含与当前参数绑定判定；不在索引中提前裁剪 cfg 或判断名称遮蔽，不扫描范围之外的表达式。
索引是当前不可变 AST 的派生工作数据，不改变冷编译与缓存命中的语义身份或编码。
最终 `Ty::Const` 的规范化统一检查已知值与已求值的符号运算是否处于非负 `int` 范围；
失败先返回无位置的类型诊断，由具体实例的调用位置补齐，不猜测模块编号，也不收窄运算中的位型。
早期求值的类型提示与最终值规范化是两个步骤：类型提示约束未定型的操作数，普通已定型常量仍按目标类型规范化；
形成数组形状、显式泛型实参和普通 `comptime int` 值实参时，则在同一求值路径上取得尚未被边界类型
窄化的实际整数位型，再复用符号实例和早期显式泛型实参的非负 `int` 范围判定，避免过大的宽值别名为小长度。
显式转换在表达式内部照常执行；只有通过范围检查的数组形状才写入形状索引。
同一实际整数值查询也用于 native 体的 panic 检查证明；宽整数的非零除数与负移位量
不能因低 64 位偶然满足某个检查便被当成另一个值。

早期二元表达式和复合赋值共用操作数类型恢复。整除或取余遇到负位型时，沿词法绑定确定无符号宽度或有符号最小值；普通非负操作数无需额外查找。类型查询不重新执行下标或右侧表达式。整数除零、整数取余的除数为零和负移位量沿 `ComptimePanic` 返回。早期保留右操作数的位置，不再把运算失败当成尚未支持的常量；晚期由 query 附加被冻结的求值入口位置。

早期、晚期和单态化分支折叠共用移位实现：按右侧类型检查符号，再按左侧位宽取模，移位后截回左侧位宽。早期优先使用已检查的操作数类型；声明、函数参数和返回值、赋值目标与聚合元素只传递类型线索，不重新执行表达式。晚期从冻结类型记录取两侧位宽，单态化从代换后的 HIR 操作数取类型。

早期和晚期求值器共用直接比较的运算符判定与词典序遍历。每项返回“小于、相等、大于”或无序，只有相等时继续比较。无序与不支持该类型的诊断分开表示，不以缓存编码的相等性代替浮点相等。早期按需从两侧的词法类型恢复无符号位型和浮点宽度；晚期按冻结的元组字段或数组元素类型解释具体位宽。显式派发的操作仍走函数调用路径。

范围模式在 AST 和 HIR 中都保留不含的上界；只有穷尽性分析内部才转成闭区间。晚期匹配按模式的冻结类型复用标量比较，负字面量不直接比较未截断的位型，字符范围也不经过整数转换。

早期赋值先按当前调用的可见范围定位局部帧和槽号，再沿点分路径、括号后的字段与下标记录投影。结构体字段保存字段名，元组字段和数组元素保存位置；执行下一层下标前先检查已有的投影，复合赋值只将目标旧值按同一 heap 账本计费后保存。右侧求值期间不保留帧内引用，也不提前清空槽；正常返回后按已保存的位置更新当前值。下标表达式中的控制流出口沿用普通求值路径，不转换为越界诊断。
早期、源码脚本和晚期读取局部数组时也沿用赋值的投影定位路径。取完下标后才复制选中的元素，不为了读取下标提前复制整个数组。没有局部根的临时值和模块常量仍走普通值求值路径；探查根时不执行下标。

晚期求值用结构化结果传播诊断和携带值的 HIR 控制流出口，不在求值帧上单独记录退出标志。父表达式只对正常值做类型规范化或继续求值；循环按 HIR 作用域接收自己的 `break` 和 `continue`，函数调用只接收被调体的 `return`，实参中的退出仍属于调用者。常量边界拒绝未闭合的出口。

晚期求值器从 HIR 局部槽出发，按从根到叶的次序保存每层字段编号或已算出的下标，每层在求下一层前检查。复合赋值只读取一次目标旧值；下标或右值触发控制流出口时跳过后续操作，正常结束时则将规范化的值写入当前聚合中的原位置，不重算左侧表达式。

点分路径先查词法绑定，否则用普通值路径的最长常量前缀确定根。类型推断按结构体定义逐段投影，求值只读一次根值，再沿记录值选择相同字段；阶段分析沿用词法绑定查找，只跟踪没有被局部绑定遮蔽的根常量，且不会为此求值初始化器。局部 `len()` 与字段链上的 `len()` 都可提供 `int` 结果类型，实际接收者和实参数量仍由求值器校验。`::` 关联项不作为字段链展开。

内建 f-string 插值在 evaluator 内按[标准库 · 静态格式化](../spec/standard-library.md#static-formatting)
渲染：格式说明用与类型检查器相同的解析器解析，`name$` 计数取当前词法帧里的 `int`
绑定，负计数是 comptime panic；标志与值分类的兼容检查复用同一套规则，随后交给
runtime 的 `std.fmt` 参照模型（`Formatter` 的 padding / integral / 结构化 debug 写入）
写出文本。只有标量、string、Ok/Err 形状、固定数组和元组有内建格式 trait 实现；其它
常量没有内建的格式化实现。未写格式码时使用默认的 `Print` 说明。插值表达式只求值一次，
从词法声明恢复其类型后，以该类型区分字符、整数符号和位宽；数组与元组把元素类型传给
各自的 `Debug` 子格式化器。字符与字符串的转义集合与 `std.fmt.escaped` 一致。

### capability registry

compiler-owned registry 以解析后的 `StableDefKey`、lang item 或 intrinsic ID 为键，每个条目
固定保存 `{ allowed_domains, effects, explicit_inputs, result_kind, evaluator_revision }`。
`allowed_domains` 是三个 comptime 域的位掩码；`effects` 至少区分纯计算、evaluator heap
分配、显式文件输入、源码解析和初始同步位构造。固定能力组以[标准库](../spec/standard-library.md#comptime-capability-registry)
为准，内部 registry 不能扩大公开集合。

类型检查在建立 comptime call graph 时验证每条边的执行域；evaluator 调用时再次以稳定 ID
检查同一条目，防止缓存或错误恢复绕过权限。用户函数没有 registry 条目，而是继承调用点
的执行域并传递检查全部静态 callee。无法静态封闭的间接调用不允许进入 late comptime；
其它域中的间接调用只有候选集合全部满足同域 capability 时才合法。

registry 的规范摘要、条目 evaluator revision 和验证器 revision 都进入
`CompilerIdentity`。标准库登记函数 body 与条目效果不符属于 compiler/std 构建错误；用户
程序命中未登记能力或错误执行域属于 `comptime-capability` 编译错误。

### late comptime 闭包

前端为每个直接或传递依赖 `type_id_count()`、comptime `TypeId.as_int()` 或编号序关系的
表达式建立 `LateConstKey`。该键包含稳定 owner、表达式节点稳定位置、规范类型、早期参数和
静态 callee 闭包摘要。闭包中的所有签名、impl、类型和调用目标必须在单态化前确定，并作为
普通可达性输入；late evaluator 不能新增图边。

单态化实例图和具体类型集合闭合后，`FreezeTypeUniverse` 按 `StableTypeKey` 排序分配
`TypeId`，得到 `TypeUniverseKey`。`EvaluateLateComptime` 只读取该 key、早期常量、已冻结
布局和已登记 capability，结果只能包含规范允许的标量叶值。结果通过 late 常量表供 GIR
重定位、运行时常量初始化和分支操作数消费；不得修改冻结 HIR/GIR，也不得触发新的前端或
单态化 query。

late 求值由 `gugu_gir::late` 执行 `FreezeTypeUniverse`（query 25，schema 2）和
`EvaluateLateComptime`（query 26，逐表达式 schema 18）。该步骤发生在 `LowerHir` 冻结之后、
`mono::close` 与全程序分析之间，不再嵌在 `LowerHir` compute 内。
晚求值时 `LetCondition` 先计算右值，再把模式匹配结果作为布尔值交给原有短路分支。绑定使用 HIR 独立的局部槽，依赖 late 右值的名字继续传播该依赖。
late 求值的元组和固定数组模式共用顺序绑定逻辑。数组的前后缀和具名中段都传播 late 依赖；
两端子模式匹配后，具名中段按元素槽计入 heap 预算并复制，匿名 `..` 不产生额外数组。
晚期数组初始化只消费 HIR 已验证的 `ArrayInitLoop`。计算完区间后，在每次进入循环时用当前实例的冻结形状核对长度，按数组槽数计入 heap 预算，再由原有下标赋值路径写入。普通循环不清空已有数组；零长初始化循环直接得到空聚合。
对 `Res::ConstParameter`，由 HIR 的声明与参数编号还原常量参数名，按闭合实例的替换表取值。参数不足或结果仍为符号时诊断；不得回退到同名常量、猜测实参顺序或重新查询语义模型。
late panic 按当前执行的 HIR 位置查找源文件路径并保留宏展开身份。query 只为尚未定位的
错误补充请求根表达式的范围，不覆盖被调用函数内已经确定的范围。由于同一会话也会
复用失败诊断，query 键额外区分闭包内各表达式的路径、字节范围与展开号。这个位置
摘要不进入成功结果表的语义键。
`InstantiateGir` 和实例 world 的 schema 分别为 18 和 10，携带每实例具体类型记录与
HIR 类型到稳定类型键的绑定；名称、布局、递归字段依赖和 vtable payload 类型
在实例闭合时收集。opaque 先还原隐藏类型，透明别名复用原类型键。

类型记录按完整 32 字节 `StableTypeKey` 摘要排序，下标即 TypeId；同时保留
规范编码以检查摘要冲突。`!` 与 `MaybeUninit[T]` 不占编号，后者内部类型仍进入
依赖闭包。unsized 切片保留类型身份但没有固定布局，不能伪造固定大小 descriptor。
vtable 记录保存接口稳定键与已检查的具体类型编号；物理 GC section 由 [GC 元数据](gc-metadata.md) 写出，当前尚未物化。

`LateKey` 保存实例摘要、owner 内表达式编号、结果类型键和完整静态求值闭包摘要。
显式 comptime 与依赖 late 的初始化器消费结果表；`type_id[T]` 和计数 intrinsic
形成可供后续 GIR 直接消费的重定位/常量条目。evaluator 只读 HIR、实例调用目标、
具体类型绑定和 universe，不持有 `Model` 或 query engine。调用闭包在执行前遍历
全部分支，拒绝未封闭的间接调用与外部函数；循环、调用和聚合分配受 fuel、深度与
heap 预算约束。结果 verifier 拒绝非固定形状标量聚合以及其它 universe 的类型引用。

早期 evaluator 保留符号 `TypeId` 的相等性和名称，数值编号与序关系只能晚求值。
阶段依赖沿 const/static、调用与表达式传播，早期使用点报 `E0054`。冻结类型表和
late 表的指纹共同进入全程序分析输入、action key 与镜像计划；缓存命中仍验证
schema、身份、排序、布局、引用与结果形状，不重新开启语义形成或可达性收集。

### 源码宏返回值

源码宏脚本的成功结果是编译器拥有的 `ParsedSource`。它只能由 `std.syntax.parse_*` 产生，不能由 Gugu 代码直接构造。`ParsedSource` 保存解析后的 fragment kind、生成文本摘要、解析上下文和本次 action 的 session-local 句柄；它不是运行时值，也不能写入常量镜像。

`SourceExpand` 接收以下返回形式：

```text
ParsedSource
Result[ParsedSource, E]
```

其中 `E` 必须实现 `std.error.Error`，且错误链和 `message()` 在同一 compiler identity 下确定。`Err` 返回到宏边界时转为编译诊断；脚本在边界内可以捕获 `SyntaxError`，把它转换成自己的 `E`，或继续尝试其它候选文本。

`parse_source` 根据当前 source slot 解析；`parse_expr`、`parse_items`、`parse_type` 和 `parse_pattern` 指定片段类别。解析 intrinsic 只产生语法树，不执行其中的函数、I/O、`unsafe` 或另一个宏。

源码宏的解析结果不仅影响诊断。脚本能捕获 `SyntaxError` 并生成备用片段，所以解析行为或错误消息改变时，必须同时升级 `ParseSource` 和 `ExpandSourceMacro` 的 schema。否则即使解析闸门按新规则执行，外层仍可能直接命中旧的备用片段。

当前版本分别为 7 和 9。解析闸门与主前端遵循相同的表达式边界：

- f-string 插值顶层的 `::` 是路径记号，不是格式说明的起点。
- 下标和切片端点接受完整表达式，只把最外层的 `..` 留给切片。
- 圆括号或方括号内的属性只关闭自己的方括号，随后仍可换行继续运算、调用或下标。
- 控制流作为运算符的操作数而缺少括号时，E0020 定位起始关键字，指出要包住整个表达式。
- 条件只统计本层的 `let` 绑定，其初值的外层逻辑运算符留给条件链。
- 控制流头部的记录构造限制在块、分支和插值内部解除，离开时恢复外层状态。

## 源码宏展开

### 展开轮次

一个 package 的宏闭包按轮次求解：

```text
parse / lex
  → configure(cfg)
  → collect current definitions
  → resolve and type-check macro scripts
  → evaluate scripts
  → parse generated text
  → merge generated fragments
  → repeat until no SourceMacro node remains
  → final definition collection and HIR freeze
```

外层 `cfg` 为假的源码宏不执行，包括表达式、类型与模式 slot；复用脚本根表达式的 cfg 活动位判断，不建立第二份活动位图。生成片段中的 `cfg` 在拼接当轮删除。每一轮只把已经冻结的定义、签名、配置和显式输入提供给宏脚本。宏不能读取同一轮由后续宏产生的新定义，也不能读取自己的半初始化结果；需要的新定义在下一轮可见。

最终 `DefId` 只能在宏闭包稳定后分配。生成定义的持久身份使用父 `ExpansionKey`、生成片段中的稳定字节偏移、名称和定义种类形成 `StableDefKey`，不能用展开顺序、线程编号或 session-local arena ID。生成 item 可以引入新的函数、类型、impl、vtable 和可达根，因此闭世界收集、`TypeId` 分配和 `type_id_count()` 冻结都必须晚于宏闭包。

宏脚本不能查询“最终是否被使用”或“最终优化后是否内联”来决定当前展开结果；这会让生成结果反过来改变查询答案。可达性和优化分析在宏闭包完成后运行。

### source slot 与名称解析

`ParsedSource` 的 fragment kind 必须适配插入位置：模块位置接受 item 列表，块位置接受语句和可选尾表达式，表达式位置接受一个表达式，类型和模式位置分别接受相应片段。片段类别不符是展开错误，不是普通类型错误。

生成文本中的自由路径按宏调用点的名称作用域解析；宏脚本自己的局部绑定不泄漏到生成源码。生成的绑定遵循生成片段的普通词法作用域，可以按正常语言规则遮蔽名称；不同展开之间的绑定身份必须不同。生成 item 遵循插入模块的可见性和冲突规则，不能靠宏展开顺序解决同名冲突。

每个生成节点保留生成文本的半开字节范围、宏调用点、宏定义点和父 `ExpansionId`。生成代码中的 `std.src.file`、`line`、`column` 使用调用点的逻辑源位置；诊断以调用点为主位置，并附加生成偏移和宏定义位置。

`std.src.file`/`line`/`column` 按 capability registry 的 `EarlyConst`+`SourceExpand` 域登记，不走普通函数调用：comptime 求值在 `call_value` 内经 `src_builtin` 直接返回调用表达式 span 的路径/行/列；普通代码中的调用由 checker 的 `src_call` 拦截并记录 `SourceLiteral` 快照，HIR 构建落成 `Literal`，因此运行时代码里的调用同样是编译期常量。二者均按解析后的定义识别路径、别名及分组导入，不把局部遮蔽项识别为查询。`std.src.caller()` 走运行时执行域；普通函数体中折叠为调用表达式位置，在 `#[track_caller]` 函数中读取隐式传播的位置。

`std.mem.embed_file` 按 `EarlyConst`+`SourceExpand` 域与 `FILE_INPUT` 效果登记，需要把物理输入根送回求值层：源码快照加载后只保留逻辑路径，`EmbedHost` 在 `load_input` 按 `CompileInput` 形态重建「逻辑目录 → 物理目录」映射并给出 canonical 输入根（`File` 输入的根是文件目录，`Project` 是 `package_root`，内存源码没有宿主）；它经 `SourceInput`/`expand::run`/`semantics::check` 挂到 `Model` 与 `EvalState`，`call_value` 的 `embed_builtin` 把参数按调用源文件的逻辑目录解析，`canonicalize` 后校验仍在输入根内再读字节（越界、缺宿主、读失败都是编译错误），结果按 `Array(Int)` 常量折叠并计 comptime heap。checker 的 `embed_call` 只允许 `const`/`static` 初始值等早期常量位置（函数体内调用直接报错），再经 `eval_early_const` 把定长 `Ty::Array(byte, N)` 与 `EmbedLiteral` 快照记入 `BodyFacts`，HIR 落成 `Literal::Bytes`；运行期代码因此接触不到文件系统，函数体只是占位声明。checker、capability 校验与求值器都通过 `canonical_item_path` 恢复导入项及别名的定义身份，不能只识别 `External` 路径而把源码声明导入送入占位函数体。Model 的常量类型形成同样按定义身份求值实际文件长度，并继承当前常量依赖栈，保证后续常量引用的数组布局与字节值一致且仍能检查依赖环。`resolve` 成功后把 canonical 路径→字节记入 `EmbedHost.recorded`，`compilation_action_key` 经 `add_embedded_file` 把同一集合注入（登记表 `Rc` 共享：语义检查克隆宿主时副本仍写回同一集合）action 输入摘要——不记录会让增量缓存把改动的嵌入字节当成旧输入而命中陈旧产物。

`EvaluateEarlyComptime`、`ExpandSourceMacro` 与 `TypeCheck` 的查询键必须包含本次实际嵌入的路径与内容。当前 query session 只按不可变键复用结果，不自动重验外部文件；因此在用户源码（包括函数体与导入别名）中识别到 canonical `embed_file` 调用时，早期常量表与宏脚本先沿原求值路径执行，发现动态路径并登记输入，再形成查询键。这类程序需要在查表前执行类型检查、早期求值和宏脚本以发现实际输入；不含文件输入的普通编译仍直接复用类型检查及后续结果。仅把文件内容放进最终 action key 不足以防止前置语义查询返回旧字节。

失败读取也由同一 `EmbedHost` 登记调用目录、相对路径和当前错误，并按确定顺序加入上述 query 键；这保证不存在文件变成目录等失败原因变化会替换旧诊断。早期常量收集延迟到类型检查的错误同样携带该失败输入，不能因常量表为空而复用旧的类型检查失败。

### 递归与预算

生成源码可以再次包含 `comptime source`。每一次新的源码宏展开都消耗以下独立预算：

- 展开树当前深度；
- 一个 action 的总展开次数；
- 生成源码总字节数；
- 生成 AST 总节点数；
- 宏脚本的 comptime fuel；
- comptime heap 字节数。

`#![comptime(expansion_limit = N)]` 为模块设置该模块展开树的深度上限；附着在源码宏位置的同名属性设置该子树上限。属性只能提出不超过 compiler profile 全局硬上限的请求；超过硬上限必须报错，不能静默截断或自动取整。其它总量预算由 compiler profile 固定，并进入 `CompilerIdentity` 或 action key。
生成文件区域同时保存继承的子树深度上限；片段内层属性在注册 token 文件区域后校验，
其上限与祖先限制取交集，后续轮次读取该有效上限。

当前实现的 profile 默认值：深度上限 16（全局硬上限 256）、总展开次数 4096、生成字节 4 MiB、生成 AST 节点 1M、宏脚本 fuel 总池 10M、宏脚本 heap 总池 16 MiB。预算规范编码与全部生成文本摘要经 `ActionInputs` 的 `macro_budget`/`macro_inputs` 进入前端 action key。

完全相同的 `(宏定义稳定键、规范输入、source slot、配置)` 在当前展开栈再次出现时，报告确定性的 expansion cycle（`expansion-cycle`，`E0048`，以宏脚本文本与 source slot 为稳定键）；带有不同已知输入的递归可以继续执行，直到任一预算耗尽（`expansion-limit`，`E0049`）。达到预算时，诊断必须列出从外层调用到当前节点的完整展开链。普通 comptime 函数递归只消耗 evaluator fuel，不增加源码宏深度；生成新的 `comptime source` 才增加展开深度。

## 抽象分析值域

### 基本事实

`AbstractAnalysis` 在显式 CFG 上为每个程序点传播抽象状态。状态至少包含：

```text
AbstractState {
    path_condition,
    integer_ranges,
    symbolic_relations,
    initialization_state,
    place_aliases,
    memory_versions,
    effect_facts,
    reachable,
}
```

整数范围至少表示有符号/无符号边界、空集合和未知；关系可以表达 `i < n`、`i + c <= n`、相等和长度关系。事实绑定到程序点、`Place` 和内存版本；不能把一个已经被写入失效的旧事实复制到新版本。

数组下标、切片、移位、容量、除法、枚举判别和 `unsafe` 前置条件都可以消费证明事实。分析器必须区分：

- `proved`：在所有符合语言语义的路径上成立；
- `disproved`：当前路径不可达或操作必然失败；
- `unknown`：信息不足、预算耗尽或分析没有收敛。

只有 `proved` 能删除运行时检查。`unknown` 必须保留原检查；它既不是错误，也不能被 lint 当成错误。

### 控制流与循环

条件分支对路径状态做分裂和收窄，合流点按确定顺序合并。`break`、`continue`、panic、return、suspend 和 unwind 只把真实可达边带到对应 successor。循环按自然循环和回边求固定点；为保证终止，抽象域使用 widening，收敛后可以用一次 narrowing 恢复精度。

最低必须支持以下事实传播：

- 常量和布尔条件；
- 数组的静态长度与切片范围；
- `Range` 的上下界；
- 循环归纳变量的初值、步长和出口条件；
- `Vec`/string/Bytes 的 `len` 与不变性；
- 初始化状态和支配关系；
- 已知纯函数或标准库函数的返回范围。

例如：

<!-- docs-example: parse -->
```gugu
fn demo() {
    let n = 20
    let v = make_vec()
    if v.len() > 10 {
        for i in 0..n {
            if i >= 2 {
                break
            }
            v[i]
        }
    }
}
```

访问点的状态包含 `v.len() >= 11`、`i >= 0` 和 `i < 2`，于是可以证明 `i < v.len()`，必须删除该访问的边界检查。若检查与访问之间存在可能改变 `v.len()` 的写入、未知调用、未建模别名或并发修改，相关 memory version 改变，证明失效，检查必须保留。

### 别名与效果

每个可变身份对象和可写 place 都有逻辑别名类及 memory version。已知写入只使受影响字段和派生事实失效；未知调用、FFI、并发边界或逃逸引用使保守的对象集合失效。COW string 的 backing seal、resource publish、集合迭代快照和 GC 写入也必须作为 effect 进入状态，而不能仅按语法名字判断。

标准库、runtime 和跨 package Gugu 函数通过健全的 `FunctionSummary` 提供可消费事实：

```text
FunctionSummary {
    preconditions,
    return_ranges,
    return_relations,
    read_places,
    write_places,
    alias_effects,
    reads_hidden_state,
    writes_hidden_state,
    may_allocate,
    may_panic,
    may_suspend,
    may_call_unknown,
}
```

摘要不能声明比函数真实语义更强的前置条件或后置事实。调用点只有证明某组
`preconditions` 后才能消费对应返回事实；无法证明时仍应用无条件 effect，并把条件事实
降为 unknown。没有摘要的普通函数按其已知 GIR effect 分析；没有可证明上界的外部函数
按未知写入、可能 panic 和可能阻断处理。

### 跨 package 公共摘要

跨 package seam 使用 compiler-owned 的 `PublicFunctionSummaryV1`。它是稳定、内容寻址的
编译产物，不是 Gugu 用户 API、package 发布格式或跨 schema 的 ABI。payload 使用本编译器
缓存的规范编码，并固定包含：

```text
PublicFunctionSummaryV1 {
    schema_revision,
    analysis_semantics_revision,
    public_policy_revision,
    target_semantics,
    mono_key,
    signature_and_abi_fingerprint,
    unconditional_effects,
    conditional_facts,
    interface_places,
}
```

`interface_places` 只能引用参数序号、返回值、公开 static 的 `StableDefKey`，以及由稳定字段
键或 tuple/array 下标组成的投影。`conditional_facts` 也只能以这些 interface place 为
输入和输出，不能把 private type、局部槽或内部控制流标签暴露为可消费事实。局部槽、private
static、arena ID、裸地址和 session-local 编号不得跨 package；对私有状态的访问折叠为
`reads_hidden_state` / `writes_hidden_state`。序列按规范编码 byte 序排序，位集合必须拒绝未知
bit，范围与关系必须通过摘要 verifier。

公共对象只能由 `PublicSummaryPolicyV1` 产生；该策略随 compiler identity 固定抽象域、
widening、迭代次数和摘要大小上限，不使用 wall-clock deadline。生成 action 以 monomorphic
GIR 语义指纹、签名/ABI、选定 impl、目标与 cfg/feature、public policy、同一 SCC 的成员及
全部直接 callee 公共摘要键为输入。生产 provenance 保存在 action record，不写进公共
payload；公共对象 key 只由上面的可消费语义内容产生。因此 body、源码排版或 callee 实现
变化会重算生产 action，但若重新证明出的公共摘要完全相同，就得到同一对象 key，依赖
package 的分析保持 green。签名、ABI、effect 或可消费事实变化必然改变对象 key。

递归和互递归函数按 SCC 共同求固定点；`AnalysisSccSummary` 一次产生该 SCC 的全部内部
摘要，随后才逐 `MonoKey` 投影公共对象，禁止成员通过半初始化公共摘要互相求值。跨 package
SCC 使用相同规则，不按 package 人为切断调用环。

公共摘要只由兼容 `CompilerIdentity` 的本地 compiler action 产生。package 归档或 build.gg
不能提供权威摘要。对象缺失、损坏、schema/target/analysis revision 不匹配或 verifier 失败
时，编译器必须从当前闭世界可见的 GIR 重算；只有没有 Gugu body 的外部函数才能退化为
保守 unknown。缓存故障不能改变优化结果之外的程序语义。

## 全程序求解

闭世界的单态化实例图闭合后，编译器必须尽可能对所有可达 Gugu 函数、标准库和 runtime
body 计算摘要，允许跨模块和跨 package 复用。工作流程为：

1. 按稳定 `MonoKey` 排序建立可达实例图；
2. 将函数按调用图 SCC 分组；
3. 对每个 SCC 用确定的初始摘要迭代求解；
4. 在递归回边应用 widening，直到摘要不再变化或达到分析预算；
5. 验证 SCC 摘要并投影 `PublicFunctionSummaryV1`；
6. caller 只依赖 callee 的公共对象 key，局部证明另留在当前 world；
7. 对无法收敛的部分返回 `unknown`，不删除安全检查。

## 当前分析管线

当前 compiler 在 **冻结后的 generic GIR body** 上运行分析：每个 callable owner 使用
`BuildGenericGir` 已验证的显式 CFG，在程序点传播 `AbstractState`（可达、区间、稀疏差约束、
初始化、别名类、memory version、效果）。抽象槽仍按 HIR local/表达式编号索引，GIR 临时值
经 `expression_locals` 与 `hir_local` 映射。每个分析体一次构建 GIR local 到 ExprId 的稠密反向索引，
保留原表达式顺序；已解析 local 的双向值与长度关系预先排序，逐程序点用线性就地并集补齐，
不再为每条语句扫描所有表达式或逐项二分插入同一组关系。其它新增事实仍走二分插入。
`IndexedBody` 为每个 `resolved` 表达式预计算整数类型界限；非整数与 128 位整数使用
`UNKNOWN` 界限，派生时保持输入区间。其它整数区间有任一端点超出类型界限时，取整个
类型范围，不对数学区间做截断求交。首次输入为 `UNKNOWN` 也执行相同
夹取，不再使用以全 `UNKNOWN` 三元组初始化的共享动态缓存，派生精度不依赖此前分析过的状态。

状态记录尚未同步的 local/表达式键，同一键的值与长度变化合并登记；输入区间实际变化时
才登记。依赖同一 local 的条目连续存储；同步时，local 键通过稠密偏移表更新该段
`resolved` 表达式，表达式键通过稠密表恢复对应单项。脏键批量排序去重，避免逐次查询
集合带来的二次复杂度；每个条目至多由其 local 键和 expr 键各更新一次。没有变化的状态
跳过派生。入口状态、不可达态复位与堆事实失效要求全量派生；join/widen 只登记四组区间中实际变化的键，并保留尚未同步的脏键，无变化的汇合不触发全量重派生。clone/copy 携带脏元数据，派生直接写回表达式区间
及长度，不再次令自身变脏。`body.relations` 按 body 固定，独立记录「关系集已并入」：
本地或堆失效时复位，关系求交只在两侧都已并入时保留；没有脏区间也不能跳过待补齐的关系。
每个 owner 的固定关系只保留一份严格有序、无重复的共享表；可达状态在入口绑定该表，
只保存按表下标索引的成员位图及不属于固定表的动态有序关系。末字无效高位保持零，
动态集与固定表不相交。入口或堆失效后重新同步只填充位图，不复制固定关系。
语义相等比较忽略派生与关系同步元数据，narrowing 的收敛判定只取决于抽象事实，
不因脏键登记顺序或缓存状态不同而增加迭代。
关系键以打包 u64 存储，固定与动态关系合并迭代仍按 `Relation` 的规范序且不重复。
同一 owner 的可达状态合流时对成员位图按字求交，动态集使用单遍双指针归并、就地收缩；
不可达状态的首次汇合继承入边的共享表。固定关系数为 F、动态关系数为 D 时，状态的关系
复制与同表比较为 O(F/64 + D)，固定表不随状态数量复制。独立分析产生的不同共享表按
完整有序事实比较，分配身份不属于语义。widening 先合并四组区间，再与普通 join 共用区间以外的
事实合并路径，避免把已由 widening 包含的输入区间再扫描一次。循环 header 回边 widening，
固定点后以重新合并全部前驱的同步迭代执行 narrowing；每轮保持健全后固定点，精度迭代受同一块预算约束。
SCC 内按原成员顺序与轮次预算迭代，保存每个成员在当前 callee 摘要下的完整分析结果；
只有某个内部 callee 的摘要实际改变时，才使其直接 caller 的结果失效，递归自调用同样处理。
不变的输入复用摘要与证明，最终证明阶段仍使用最终摘要对应的结果；预算耗尽切换到保守摘要时
也执行相同失效规则。复用不改变 join、widening、诊断或预算耗尽的判定。
前向迭代用按块编号索引的 dirty 表跳过入状态未改变的块，仍按原块顺序扫描并保持
原轮次预算；合流改变目标状态时标记该块。同步 narrowing 仍在每轮合并全部前驱，
不使用前向迭代的跳过规则。分支传播复用同一状态，只记录分支假设实际改写的区间与关系，传播后恢复原值、可达性和脏元数据；每条边看到的分支前事实相同。普通合流仍按完整抽象事实求交与汇合，不能只合并分支改写的槽。

单 entry、单 Return、无回边且按块编号顺序连接的直线 CFG 允许标量叶快速解释：所有 local 必须是纯位值，只接受纯值/数值运算、转换和显式 checked op，以及 StorageLive/StorageDead、位值 Copy 与 Nop；拒绝调用、intrinsic、managed allocation、聚合构造、捕获、suspend、异常流、assembly、safepoint、发布/资源动作与特殊区域。快速路径使用同一个 `execute_statement`、证明函数和 summary/访问规则，一次遍历形成 return range、效果与 proofs；不能把未证明的 checked op 标记为安全。其它 body 继续通用 CFG 固定点；块迭代预算为零时仍走通用保守路径。

管线顺序为 `LowerHir`（只构造、校验并冻结，版本见 [query 注册表](monomorphization-cache.md#query-registry)）→ `BuildGenericGir` →
`mono::close` → `late::run` → `gir::attach_fragments` → `WholeProgramAnalysis` →
`EscapeAndPlacement` → `PublicFunctionSummary`。分析输入使用放置前的 generic GIR 指纹。
`WholeProgramAnalysis`（query schema **7**）输入指纹含冻结 HIR
指纹、generic GIR 指纹、late/mono 图指纹与策略字节；其内再嵌套 `AnalysisSccSummary`
（27，schema **5**）与 `FunctionAnalysisSummary`（23，schema **5**）。身份键为 `MonoKey`
（见[单态化与编译缓存](monomorphization-cache.md#mono-closure-public-digest)）。

三层 query 的 payload 使用同一套二进制规范编码：小端、长度前缀、枚举判别字节，
同一输入编码出的字节恒等。SCC 层编码一次实例记录并记录每条记录的字节区间；
函数层 payload 直接取记录内的摘要区间（`Bytes::slice` 零拷贝共享），不再重编码；
world 层按全局 mono_key 序复制各 SCC 的记录字节，只重新编码 proof 表（proof 的
排序与冲突降级是全局语义）。session 内新鲜路径持有类型化对象，不做编码往返；
缓存命中路径先按 schema 解码，再校验 `input_fingerprint` 与成员一致性。
SCC 按实例图的凝聚顺序求解，每个实例具有独立固定点状态；解释器共享 owner 的 generic
GIR，并在 world 内懒初始化一份只读 PassingTable，供全部实例与 SCC 轮次复用；调用点消费该实例实际选中的 callee 摘要。`InstantiateGir` 仍从 HIR 收集调用边，
不从 GIR 重解析。运算符、迭代、try、格式化与局部 static 初始化器的调用效果均进入分析。
函数 query 只投影已完成 SCC，不通过 query 读取半初始化成员。共享 HIR 检查必须在所有
可达实例中都得到相同安全证明才可省略。证明只写入 `AnalysisWorldV1.proofs`，不回写
`RuntimeCheck`，不回看 `CheckedSemantics` 侧表，也不参与类型推断或 impl 选择。

类型检查期写在调用表达式上的 `PANIC`/`ALLOCATE`/`SUSPEND` 是上界；闭合后由选中实例
摘要取代，写回调用目的地不再重放该上界。未命中实例的普通调用才回退保守摘要。

`[T; N]` 与 `&[T]` 的固有 `len` 由类型检查在用户 impl 之前命中，HIR 降为
`Builtin::Len`；数组长度为类型中的 `N`，切片长度进入 `Len` 值槽，可被 `v.len() > 10`
一类比较收窄。入口按局部整数类型播种位宽边界（例如 `u8` 移位量下界 ≥ 0）；
调用 unwind 边只在当前状态已可能 panic 时传播，不把 CFG 上的 cleanup 边当成必然 panic。

`dyn Any.downcast_copy` 可能执行 COW 封存与资源 lease 取得，摘要保留可能分配、隐藏状态写入和 heap alias 效果，并使跨调用的堆事实失效；`is` 与 `downcast` 只读取类型身份和载荷引用。

固定 **`analysis_semantics_revision = 9`**、**公共摘要策略 revision = 2**（与公共摘要对象复用同一版本常量）
（默认 SCC 迭代 32、块迭代 256）。SCC 轮次或块迭代超预算 → 该 SCC 摘要取保守值、
`budget_exhausted = true`，检查保持 `Unknown`；**不是**用户 `Error`。耗尽沿调用边向 caller
传播：world 的 `exhausted_owners` 列出至少一个实例的自身 SCC 或可达 callee SCC 耗尽的 owner，
placement 只对这些 body 按 unknown 放置。
分析语义 revision 从 8 升至 9，使旧的 proof 与摘要失效；首次未知整数区间也按类型夹取，
不能继续复用可能受旧派生缓存历史影响的结果。
内建函数表里的实例跳过 solver：SCC 摘要与 proof 由构建期录制的分析分片组装，query 键与
指纹不变（见[内建函数表](monomorphization-cache.md#builtin-function-table)）。

证明读检查表达式所在程序点、当前 memory version 上的状态。收敛后证明与摘要共用一次块重放：直接消费各块已求得的入口状态，在检查语句执行前记录证明，块尾收集效果与返回范围；入口状态此后不再被读取，无需为最终重放复制。无检查块仍参与摘要。预算耗尽时保留原有的保守摘要与检查处理。不可达块保持空事实数组，第一次 join/widen 时由真实入边完整建立，证明仍为 Unknown 且不执行状态转移。末个检查后的语句只能影响摘要，不能改变已收集的证明。静态数组长度直接读类型，动态长度只读当前区间，不为长度查询复制整份抽象状态：

- 数组 / 切片下标：`0 <= i < N` 或 `0 <= i < Len(base)` 才 `Proved`；字面量越界仍
  `Disproved`。切片 `Bounds { slice: true }` 要求 `0 <= start <= end <= Len`，允许长度处的空切片。
- 除法：除数区间不含 0 → `Proved`；字面量 0 → `Disproved`；否则 `Unknown`。
- 移位：移位量区间下界 ≥ 0 → `Proved`；负字面量 → `Disproved`。
- Unicode 标量：值区间完全落在合法 scalar 且不含 surrogate → `Proved`。
- 浮点转整数与 Utf8Boundary：可保持 `Unknown`。
- 只有支配该检查点的 `Proved` 写入 `AnalysisWorldV1.proofs`；**不删除** HIR 检查节点
  （物理消除在 LIR 优化管线完成）。

复合赋值按操作符更新原值，范围越过整数位宽时取该类型的保守范围，不能保留未回绕的
数学结果。循环再次执行表达式时清除该表达式上次求值的等式与范围。引用写入、未知调用、
挂起和隐藏状态写入使标量与长度事实一同失效。memory version 用入口版本与未知写入版本
表示，循环写入不能使版本号无限递增；narrowing 使用全部前驱重新构建输入而非对旧上界做 join。

未知调用、别名、并发、FFI、asm、spawn、COW seal、resource publish、长度可能被改写的
路径一律保留检查。跨函数 `FunctionSummary` 含规范字段（返回区间/关系、读写 place、
别名效果、hidden state、`may_allocate` / `may_panic` / `may_suspend` / `may_call_unknown`）
以及长度失效用的 `may_mutate_len`；首轮实际分析建立返回范围，后续迭代合并效果与返回上界。
所有可达返回出口的区间共同形成摘要；调用点消费已选实例的范围。未改写参数的直接 `len`
返回可形成 `EqLen`，纯调用将该关系映射到实参长度；写入或并发边界后不得恢复旧长度事实。
`Builtin::Len` 是纯函数。直接函数项调用按 `Resolved(Def)` 进入调用图与摘要查找，
不把已知 callee 当成 unknown。`PublicFunctionSummary`（28，schema 2）从已完成实例 SCC 投影
`PublicFunctionSummaryV1`：公共函数实例产生内容寻址摘要对象，经
`ActionInputs::add_public_summary` 进入前端 action key；私有函数不产生公共对象。
interface place 只引用参数序号、返回值与公开 static 稳定键投影，私有状态折叠为
hidden-state 标志；对象 key 只由可消费语义内容产生。磁盘 object 持久化与跨
package 消费尚未接入 CLI。

证明在冻结 HIR 与 generic GIR 就绪后写入 `AnalysisWorldV1.proofs`，不回写 HIR。
单态化闭合与公共摘要投影在冻结之后执行（`mono::close` → `late::run` →
`analysis::run_world` → `summary::project`）。world 的输入指纹取冻结 HIR、generic GIR
与实例图/late 指纹，不混合证明输出。后端 `ImagePlan.runtime_checks_elided_count`
统计 `Proved` 数量、`mono_instance_count`/`mono_root_count`/`mono_graph_fingerprint`
暴露闭世界实例图，供 smoke；**不改变**语言语义。`ActionInputs` 的 `macro_budget`、
`analysis_policy`、`analysis_world` 指纹与全部公共摘要对象键进入前端 action key。


局部证明按 `MonoKey`、闭世界、目标、feature/cfg、runtime/标准库版本和分析策略缓存；公共
摘要还按独立 schema、analysis semantics revision 和 `PublicSummaryPolicyV1` 版本化。
`ForeignLeaf`、`ForeignBridge`、内联汇编和未登记的 C 回调不能被假定为纯函数；除非有显式
且可验证的 ABI 契约，否则按 unknown 处理。

分析尽力覆盖全程序，但不承诺解决所有人类可读出的关系。健全性优先于完整性：求解超时、
内存不足、循环不收敛或 alias 不明都只能降低优化机会，不能改变合法程序的结果。

## 优化、类型与 lint 的边界

`AbstractAnalysis` 不替代类型检查：类型推断是静态约束求解，泛型参数和 impl 选择不能从一次运行时抽象执行中“观察”出来。它可以消费已确定的 `ConstId`，也可以为优化提供 `T` 已具体化后的布局事实。

GIR 优化器消费 `proved` 事实，执行边界检查消除、不可达块删除、常量分支折叠、无效检查消除、内联成本评估和逃逸/放置决策。任何删除都必须由 verifier 检查其前置证明仍支配该操作；写入、调用、suspend、panic cleanup 或 CFG 重写使证明失效时必须重新分析或恢复操作。

lint 只消费分析结果，不改变类型、控制流语义或运行时错误行为。可由该分析驱动的 lint 包括恒真/恒假条件、不可达代码、必然失败操作、永远无法满足的模式和冗余边界检查；具体 lint 名称只有在词法/诊断规范登记后才成为公开兼容面。函数是否被使用必须从宏展开后的闭世界根、导出、`used`、vtable、`type_id`、C 回调和测试入口计算，不能用文本搜索替代可达性图。

## Query 与 verifier

comptime、源码宏和抽象分析必须是独立 query，不能通过可变全局状态把结果塞进 HIR 或
GIR。官方 query 至少包含：

```text
ParseSource(source_fingerprint, source_slot)
ExpandSourceMacro(call_key, round, source_slot)
AnalysisSccSummary(scc_key, analysis_policy)
FunctionAnalysisSummary(mono_key, analysis_policy)
PublicFunctionSummary(mono_key, analysis_semantics_revision, public_policy_revision)
WholeProgramAnalysis(world_key, analysis_policy)
```

`FreezeTypeUniverse` 产生排序后的具体类型集合、稠密编号与 `TypeUniverseKey`；
`EvaluateLateComptime` 产生不可变 late 标量。`AnalysisSccSummary` 独占摘要固定点求解，
`FunctionAnalysisSummary` 只是从已完成 SCC 结果投影单函数内部摘要；
`PublicFunctionSummary` 验证并擦除非 interface place 后，产生内容寻址公共对象。
`WholeProgramAnalysis` 包含排序后的可达图、SCC 摘要、公共摘要键和 world-local 证明事实。
所有结果通过已有 query 状态机和 cycle/fixpoint 规则生成，不返回半初始化对象。

两个源码宏 query 在前端注册：

- `ParseSource`（编号 21，schema 7）的 key 是 `(source slot 字节, 生成文本 BLAKE3)`；计算闭包
  用主 lexer/parser 对文本做一次性闸门解析，成功返回空结果，失败返回首个语法错误的
  消息与字节偏移。诊断只经 payload 传递（结构化 `SyntaxError`），不进入持久缓存。
- `ExpandSourceMacro`（编号 22，schema 9）的 key 包含 source slot、轮次、调用模块和逻辑位置、
  脚本文本、当轮所有源码内容摘要、名称指纹、cfg 规范串与 registry 摘要。
  计算闭包在 SourceExpand 域执行脚本，结果保存 `(source slot, 生成文本, fuel 用量, heap 用量)`；
  求值失败诊断经 `store_errors/restore_errors` 缓存并重绑定当前源码表。
  action 的总预算在 query 外扣除，冷热命中一致；总量超限不写入宏求值缓存。

拼接阶段（注册生成快照与展开记录、把片段解析进宿主 arena、执行片段 cfg 与列表
手术）发生在 query 之外，由轮次驱动器在宿主模块上完成；同一份生成文本在解析闸门
与拼接各解析一次，两次都使用主 lexer/parser，结果由确定性保证一致。

分析 query 在前端注册，身份键为 `MonoKey`：

- `AnalysisSccSummary`（编号 27，schema 5）的 key 是排序后的 `MonoKey` 集、
  analysis policy 与 world 输入指纹；计算闭包内对具体实例做摘要固定点，
  不经 query 读取本 SCC 的半初始化结果。
- `FunctionAnalysisSummary`（编号 23，schema 5）从已完成的 SCC 摘要投影单个实例。
- `WholeProgramAnalysis`（编号 24，schema 7）按实例图凝聚拓扑请求上述嵌套 query，
  合并为 world-local 共同证明、按实例排序的摘要与预算耗尽 owner 表。
- `PublicFunctionSummary`（编号 28，schema 2）以已完成 world 的结果指纹隔离生产者输入，
  投影不含私有定义的效果与参数序号；内容对象键独立于 body 和稠密定义编号，并进入前端 action key。

每个 GIR 改写 pass 必须在调试构建运行局部 verifier；跨阶段边界运行完整 verifier。verifier
至少检查：

- late comptime 闭包只读取冻结 type universe，且没有形成新类型、调用边或源码；
- `proved` 下标事实支配被删除的边界检查；
- 事实引用的 memory version 在中间没有被可能写入的操作失效；
- 摘要的调用效果覆盖 callee 的真实操作；
- 公共摘要只含可表示的 interface place，且条件事实不能在未证明前置条件时使用；
- 生成 AST 没有遗留 `SourceMacro`、错误节点或未解析定义；
- 成功 GIR/LIR 没有未物化的早期 comptime 值、悬空 arena ID 或未知语义占位；GIR 中合法的
  `LateConstRef` 必须指向当前冻结 type universe 的成功结果，进入 LIR 前必须物化。

分析失败不产生成功的“猜测摘要”。失败 query 只能缓存本 session 的错误或明确的 unknown
结果；unknown 的优化结果必须与保留全部运行时检查的结果语义等价。

## 确定性与资源

宏执行、摘要求解和局部分析可以并行，但输入遍历、SCC 顺序、事实合并、诊断排序和缓存编码必须确定。线程编号、完成顺序、hash table 遍历顺序、宿主地址和临时文件名不得进入结果。

源码宏的生成预算与抽象分析预算分别计账。分析器可以使用时间、内存、迭代和摘要大小预算；达到上限时返回 `unknown` 并记录可诊断的分析备注，不把资源不足伪装成用户程序错误。语言语义只依赖健全性，不依赖某台机器恰好完成了更多分析。
