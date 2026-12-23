# 性能与延迟门禁

本章登记发布 workload 的测量面：哪些用例算数、报告哪些指标、性能参数只允许由什么数据调整。它是实现说明；工作负载语义本身以 [spec/](../spec/) 为准。

## 门禁原则

- 性能参数只由真实 workload、确定性参照模型与 release 镜像数据调整；不针对单一 benchmark 走特殊路径。
- 默认 `cargo nextest run --workspace` 不跑任何 bench；全部 workload 由 `cargo bench -p gugu-compiler --bench <name>`（`harness = false`）手工验收，输出人读指标。
- 指标单位固定：吞吐 `item/us` 或 `op/us`，时间 `µs`，镜像 `B`；每次运行必须同时报告规模（items/producers/rounds），单独的数字不算记录。

## 默认正确性套件

两档优化的真实运行验收使用 `crates/gugu-compiler/tests/fixtures/optimization_runtime.gg`，
覆盖通道传递闭包、显式 GC、协程恢复、定时等待与取消、信号订阅关闭、文件读写及退出清理。
在该目录分别执行 `gugu build optimization_runtime.gg -O --target-dir /tmp/gugu-speed`
与 `gugu build optimization_runtime.gg -Os --target-dir /tmp/gugu-size`，预先创建输出目录；
在 `/tmp` 运行两个镜像，均须输出 `optimization runtime ok` 并以 0 退出。
该验收涉及真实线程和文件，不进入默认单测。空程序另用 `fn main() {}` 测量，
`--format json` 的 `build-finish.payload.image-plan` 同时报出镜像字节、机器码字节、
静态指令、函数、spill/reload 与源码表大小；静态总数包含实际可达的 runtime，不能当作 main 本体的指令数。
Speed 和 Size 分别记录结果；减少内联可能保留额外调用，Size 不保证每个输入都严格小于 Speed。

语言、标准库和协议用例按所检查的产物选择编译阶段：只校验词法/语法、类型诊断、冻结 HIR
或 `gugu doc` 输出的用例走 `Compiler::compile_sema_for_test`；只观察单态化闭包、GIR 或
前端分析结果的用例走 `Compiler::compile_frontend_for_test`；检查 LIR 或解释执行用户程序的
用例走 `Compiler::compile_to_lir`。这些入口与完整编译共享目标选择、内建制品与前置校验。
需要解释运行时入口的用例通过测试专用 `Compiler::for_interpreter` 保留 runtime 标记根，
并显式声明额外观测的入口，在被测程序的同一次编译中获得生产 LIR、函数适配器与对应的
GC 类型元数据；不再额外编译 `fs_api.gg` 并拼接不同 world 的产物。仅执行运行时协议的
用例按目标编译一次最小入口 `fixtures/main_unit.gg` 并在进程内复用，显式保留文件服务
初始化及直接观测的共享堆入口，其依赖和关闭回调适配器沿同一单态化闭包生成。
预编译函数表仍只是可缓存子集，不能充当完整执行闭包。
同组测试复用 `Harness` 与线性内存并在场景间重置状态；需要访问私有 `std.runtime.*` 的探针模块以
`std/runtime/fixtures/` 前缀追加到已物化 artifact 之后，避免为了单份探针重编全部标准库。
文档围栏按原登记逐块执行，普通围栏编译到已验证 LIR，带预期输出的围栏继续逐字节比较解释器的输出。

手工构造文件或 socket 控制页时，测试必须补齐正常创建路径负责的关闭回调登记。登记使用真实函数适配器、类型描述符和值发布逻辑；DNS 请求完成后的共享 worker 池须在服务退出时释放。测试若独立解释可能被内联移除的用户函数，应以 `#[used]` 明确其观测入口；运行时片段断言则使用实际需要该服务的输入，不能要求无关程序保留它。

检查 runtime 契约、物理栈图、机器码、目标 ABI、重定位或镜像的用例使用对应的后端产物。
概述示例检查多文件项目完整编译产出的 ELF，A64 镜像用例验证目标装配。CI 的格式化与集合用例还执行
实际生成的镜像，覆盖从 Gugu 源码到宿主运行的路径。

根 `clippy.toml` 登记了生产 `Compiler::compile`。CI 对 workspace 所有常规 target，以及
启用全部特性后的测试 target，运行 Clippy `disallowed_methods` 检查。测试直接调用生产
入口会报错。完整编译用例使用 `compile_full_for_test`，断言负责说明所需的后端契约。

### 本地全量测试

本地优化以完整正确性套件的真实编译和执行为测量对象，分别记录重新编译耗时、
已有二进制的执行耗时、用户态/内核态 CPU 时间与峰值内存。`time -v` 的最大 RSS
是单个进程的高水位，不能当作所有并发测试的总内存；堆分配次数与存活峰值另用
heaptrack 记录。权限不允许 `perf record` 时用 gprofng 的用户态时间采样和
Callgrind 指令计数定位调用链，不能把插桩后的耗时当作正常执行延迟。
Heaptrack 采集使用 `--record-only`，离线分析显式调用 `heaptrack_print -f <报告>`，
避免工具自动启动 GUI；采样报告与临时配置放在 `/tmp`。

重复工作在生产路径归属层消除，不给测试增加另一套编译实现：

- `gugu doc` 渲染行内代码时直接消耗相邻等长的反引号，不为这些已经配对的标记分配索引；
  只有遇到长度不同的标记才索引剩余分隔符，保留原有的最近配对、孤立标记和 HTML 转义结果。
- runtime glue 绑定表只构造一次 mangled 符号集合，点查不重新哈希、格式化全部绑定；
  内部摘要的十六进制字符直接编码，既有符号字节与绑定指纹不变。
- runtime artifact 的 opaque 表与函数层字节用 `Bytes` 切片共享输入缓冲；静态嵌入不复制，
  文件输入收编 `Vec` 所有权。对象缓存只解码一次，语义失败仍隔离坏对象；容器布局、
  schema、摘要、UTF-8、目标及安装端的内容校验不变。
- 内建前缀缓存只保存按目标、实际物化表内容身份与层 revision 验证过的不可变解码基底，
  最多登记八份输入缓冲身份；持有 `Bytes` 所有权并比对元数据、缓冲位置与长度后，热命中
  不重算大表摘要。新缓冲先计算实际内容身份，相同目标与内容可以共享解码 cell；不同制品
  的首次解码不占用登记表锁。命中复用语义/GIR 表与结构验证结果。每次安装仍按当前
  `SourceMap` 重建名称/导入记录对应的 `Span` overlay 并校验源、模块前缀，记录本身共享；
  用户派生数据留在会话侧追加，编号与诊断位置不跨会话复用。稠密表保持共享前缀，owner
  的输入身份单独重建，不能在追加时展平整表。
  首次加载 HIR 时，`Validated::decode_shared` 在完整解码与结构验证后直接从原规范字节
  计算指纹并共享各表，省去整张 HIR 的重新编码；入口不接受可与字节混搭的外部 Module。
- 语义模型按模块用哈希索引本地名称、导入别名、源码位置和模块路径，并在模型创建时固定
  名称指纹；名称解析和 HIR identity 收集保留旧扫描的首次命中顺序。HIR lowering 将检查计划按
  表类与表达式编号排序索引，调用、模式、格式化、汇编、foreign call 和 adjustment 点查由
  全表扫描改为二分查找。
- 单态化上下文按稠密 `DefId` 索引首次 capture 的类型参数；闭包按 `DefId` 索引 GIR body，
  避免每个可达实例线性扫描 body 表。runtime glue 源定义按登记表槽位惰性索引，缺失也只
  记忆化到当前不可变 world，不跨编译复用。
- 内建解析结果在构建期完成词法、语法、cfg 与源码宏展开后物化，冷进程直接解码；
  引用图的无环及边界校验只执行一次，后续会话克隆 AST 并恢复 Span，保留完整 token、
  trivia 与展开来源。持久 Span 仅编码四个 `u32`，路径和行列从已验证源码恢复，避免每个
  AST 位置重复保存路径及在解码时逐个分配。内建单态化实例按完整 `MonoKey` 录制，复用 owner 遍历、具体类型
  和隐含 glue 收集结果；命中仍执行摘要碰撞检查及全世界类型冻结。用户 impl、用户类型
  与 pack 生成的额外局部编号不进入这份共享实例缓存，详见[单态化与编译缓存](monomorphization-cache.md)。
- GIR/LIR 的后继与边遍历借用原始存储，不在固定点、可达性或 verifier 循环里构造
  临时 `Vec`；保留顺序、重复边、unwind/cancelled 与 switch 默认分支。poll 环检测
  的每个 DFS 栈帧持有迭代器，不随游标推进重复扫描、过滤和分配后继集合；编辑态
  block 状态按 arena ID 索引，删除洞保持不可达，不为每条边线性扫描活跃 block 表。
  region 候选通过支配检查后才构造活跃性，不为无候选函数执行无用分析。
- LIR 活跃位图用共享不可变快照和写时复制，零集合与未变化的块状态不重复分配；
  本块生成的 use 集合只计算一次，实际位变化后才复制原始字长，不按扩容策略浪费大函数内存。
  操作 verifier 的短参数/结果列表和重写时的短边快照使用内联缓冲，较大列表仍扩容。
  更新不能污染已发布快照，不限制 arity、不截断位图，也不改变尾部 padding 的根判定。
- 规范编解码的字段与元素短路径允许跨 crate 内联；解码游标只持有尚未消费的字节后缀，
  读取按长度检查并推进切片，避免每字段累计偏移加法与重复范围判断；映射排序仍比较
  完整 key 编码，零字节元素仍按声明数量消费，尾随字节仍拒绝。编码布局、长度校验和 GBC1 revision
  不因此改变。`canonical::hash_domain` / `hash_derive_key` 复用线程局部编码缓冲，
  `QueryResult::new` 改用流式 BLAKE3 摘要，消除大型 payload 的二次分配与拷贝。
- `SourceSnapshot` 以 `Arc` 共享只读文本、行首表与摘要，内建源码快照克隆降为 O(1)；
  ASCII 行列号直接由字节偏移计算，非 ASCII 行以稀疏 Unicode 列检查点限制回扫长度，
  span 克隆共享逻辑路径分配且持久编码形状不变。`TypeCheck` query 改用规范二进制编码并
  跳过未命中路径的二次反序列化。
- `GirBody` 与 `LIR::Body` 指纹按 world 缓存并复用物化解码阶段的结构校验，避免
  `placement`、`verify_world` 与 `x64::codegen` 重复序列化整表函数体；
  `gir::pass::cow` 对无 `CowSnapshot` 函数早退并用稠密 `Vec` 替代 `BTreeMap`；
  `gir::placement::region_decisions` 对无受管分配的函数跳过 `RegionFacts` 支配与边界分析，
  并缓存每个 body 的分配点与 definition 环境存在性。late 分析按 definition 和 call site
  建稠密/有序索引，无直接 late seed 时跳过不产生变化的传播固定点。
- `LirIndex` 按 definition、HIR local 和具体 body 建 capture cell 槽位索引，闭包环境的
  placement 与压缩可行性在单个 LIR build 内按定义记忆化；具体调用 site 使用已排序表二分
  查找，避免每个闭包创建点重复遍历 owner、body、local 和调用表。
- 过程内抽象分析固定点在块与轮次间复用 `AbstractState` 与分支暂存缓冲，采用回调式
  边展开消除每块/每边克隆与 `Vec` 分配；`sync_resolved` 预计算固定类型边界，按发生变化的
  local/表达式增量派生；同一 local 的依赖连续存放，避免整表扫描与共享动态区间缓存；
  widening 后只合并区间以外的事实，避免重复扫描四组区间；`narrow` 仅在 `widen` 实际将
  区间端点外推至 `±∞` 时执行，无外推循环的精确最小不动点直接跳过多余轮次。
- `lir::verify::provenance` 增加直接栈来源（`Origin::Stack` 与短 `Derived` 链）零分配
  快路径，对无栈槽函数跳过寿命固定点并按块分桶排序寿命事件；`lir::pass::poll` 预折叠
  块成本、仅传播变更块、复用未改 CFG 上的循环入口成本，并将未被 cut 的正成本环快速
  提升到预算饱和值。
- `x64::codegen` 以借用视图零克隆计算 `FragmentPayload` 指纹，并对本次现算片段跳过重复
  自哈希；`x64::alloc::rewrite` 直接接管 `SelectedBlock` 所有权且不逐条克隆 `Inst`；
  `x64::layout::relax` 改为单次指令长度计算加纯整数前缀和松弛，不再在松弛循环中反复
  执行整函数汇编；`x64::metadata` 建立稠密站点索引、二分值查找、有序数组边界与惰性
  `LiveValues`，消除安全点与落地表构造中的二次方扫描。
- 构建与链接布局：`[profile.dev]` 与 `[profile.dev.build-override]` 保持 `opt-level = 3`、
  `debug-assertions = true`、`overflow-checks = true` 并关闭 DWARF 调试信息（`debug = 0`），
  workspace 统一 `sha2 = "0.11"` 消除隐式双份编译；`gugu-compiler/build.rs` 以受限线程池
  并行物化五目标并通过 `hard_link` 复用构建产物；14 个 `gugu-compiler` 集成回归合并为单一
  `tests/integration/` 二进制并关闭无单测库目标的 `[lib] test`。
- 前端全链路深度优化（基础层、ABI、语义/HIR、GIR/单态化与 LIR）：
  - `gugu-runtime-abi`：`StrideDivision::verify` 改为 O(1) 区间解析判定替代 `0..=MAX` 全量枚举；
    `stackmap_codec::encode_for` 消除 O(F²) 重叠扫描、O(F×S) 安全点计数、O(S×U) 去重线性查找与
    `SafepointLayout` 整表克隆，合并校验与单遍 `map_record_into` 编码；`source_map::encode` 改用
    相邻路径快跳 + 哈希表收集唯一路径，并在单遍 `BlockDecoder` 中完成结构校验与逐记录往返比对。
  - `gugu-base`：`canonical` 为已知长度序列/结构体提供直接写入与零偏移回写，`MapEncoder` 改为
    连续字节缓冲加区间排序；`SharedTable` 支持前缀共享判定与切片复用；`Span::rebind_table` 原地
    重建表身份，内建源码前缀合并改用有序二分替代 `BTreeSet`。
  - `gugu-sema`：`SymbolInterner` 改为 `Arc` 写时复制；单索引桶不分配列表，多索引桶仍逐项按完整字节查找。
    已经是 `str` 的输入不重复验证 UTF-8；持久表示继续保存按插入序的文本和区间，不保存桶。
    `ast::validation` 为 `rebind_table` /
    `rebind_spans` 提供无错专走路径；`DecodedParsedPrefix` 与 `DecodedSemaPrefix` 缓存一次性结构
    验证、单遍 `compute_prebuilt_digests`、前缀布局缓存与前缀 `identity::collect_with_prefix`；
    `hir::Validated::freeze_with_prefix` 对未改共享前缀直接拼接原始规范字节并仅校验新增尾部；
    `validate_traits` 按 `(interface_id, SelfHead)` 分桶消除 O(I²) 重叠检查。
  - `gugu-gir`：`CachedBuiltinInstance` 预计算摘要、callee 摘要、`InstanceSummaryV1` 及其规范字节，
    `MonoWorldV1::graph_fingerprint` 流式复用已编码字节；`gir::verify` 使用零分配前驱与撤销栈；
    `gir::pass` 新增只读候选快筛、位图 `trailing_zeros()`、O(B+E) `cfg::merge_blocks` 与带版本戳
    常量传播；`PrefixPlacementCache` 与 `ConcreteBodyCache` 按不可变内建前缀跨会话复用 placement、
    具体 GIR 体与全管线优化结果，并按单遍编码同时冻结 placement 指纹与 payload；`InstalledFunctions`
    缓存八槽不可变函数表分区校验结果。
  - `gugu-lir` 与 `gugu-frontend`：`LiveSet` 对 ≤128 槽/值采用双字内联零堆分配，`LiveValues` /
    `LiveSlots` 改为按块序构造的扁平 CSR 与连续机器字矩阵（零逐块 `Vec` 重分配、零排序，省略
    冗余 `incoming` 矩阵）；`uses::verify_compact` 单遍原地核对；`poll::body_flow_with` 为无环可达
    CFG 提供线性 DAG 快路径；`installed::LirPartitionSlots` 按不可变分区缓存已解码 body、内容指纹、
    标准 `TargetOracle::poll_cost_identity` 验证状态与懒计算 `BodyStackMapDemand`，在 body 修改或
    裁剪时精确失效，使热编译 `gugu_lir::build` 与 `stackmap::derive_demands` 跳过重复反序列化、
    校验与栈图分析。
- 后端全链路深度优化（`crates/gugu-backend`，零外部新依赖、零 `unsafe`、不向前端转移负载）：
  - 分区缓存、零 serde 直读解码与扁平池表示：`x64::installed::X64PartitionSlots`（及 `a64::installed::A64PartitionSlots`）
    按不可变内建分区单槽驻留当前活跃目标缓存（切换目标前先驱逐旧槽防止跨目标 RSS 叠加），以单遍直读规范二进制解码器
    `x64::installed_decode::decode_fragment_with_facts` 同时产出 `FragmentPayload` 与 `FragmentFacts`，并对原始规范字节
    直接校验指纹免去重新序列化；`FragmentPayload` 将 `point_outgoing_roots`、`value_segments`、`site_u32_pool`、`site_constraints`、
    `site_cold_edges` 扁平化为每片段连续 `Box<[T]>` 池，配合 3 元素内联 `SmallU32`、`Box<str>` 行号与轻量预扫描精确分配，
    将 `SitePayload` 由 216 B 缩至 144 B、`PointPayload` 由 48 B 缩至 32 B、`ValuePayload` 由 40 B 缩至 24 B；
    `CachedX64Slot` 同步缓存已验证指纹、`CachedFragmentMetadata`（`CompactSafepoint` + 分区共享 `InternedMapRecord` 池 +
    `Landing` + `CachedSourceData`）与 `body.data` BLAKE3 摘要。
  - 专用键散列、符号与胶水解析缓存：`x64::fast_key` 提供 32 字节摘要身份散列 `HashMap32`/`HashSet32`、符号字符串快散列
    `FastSymMap`/`FastSymSet` 与大端首字序比较 `cmp_bytes32`；`x64::mangle` 新增 `OnceLock` 缓存 `runtime_cached`、
    `const_symbol(0..256)` 与 512 字节 `HEX_PAIRS` 查表；`x64::glue` 修正跨 crate `pub const GLUE_DEFS` 指针等值缺陷并扩容
    `GLUE_RESOLVE_CACHE_CAPACITY = 4`，补充未封口/已封口/归属三层有界缓存、`resolve_for_reachability` 轻路径与 `has_foreign_bridge`
    门控；`NativeLink::STDLIB_CACHE`、`EncoderContract::cached`（`&'static` 零克隆）与 `a64::definitions::runtime_definitions_cached`
    消除重复表构造。
  - 可达性、元数据与低开销代码生成：`reachability` 引入 `CachedMachineGraph` 与 128 槽栈上直接映射 `seen_runtime`；
    `x64::metadata` 采用 O(N) 二路归并 `assign_rvas`、直写栈图编码 `encode_stackmap_direct`（稠密 `pool_id` 去重 + 惰性
    `bytes_to_raw` + 复用 `SafepointScratch`）与单源文件预编码源码块 `PreEncodedSourceBlock`（热路径仅回填 `file_id` 后整段拷贝）；
    `x64::layout` 简化块序调度与 `flags: Vec<u8>`，`x64::fs_native` 用位掩码快筛替代反复字符串匹配，`x64::alloc` 精简重写与并发路径分配。
  - 零拷贝镜像链接：`x64::elf::link_world`、`x64::pe::link_world` 与 `x64::macho::world` 直接引用 `X64World` 片段消除中间拷贝，
    以 `HashMap32` 直查 `global_va_map`/`global_rva_map` 与类型描述符地址、内联 `pc_rel32`/`align_up` 与流式 `BufHasher` 镜像指纹；
    ELF 镜像维持按 VA 顺序单遍写入 `Vec::with_capacity(rw_end)`，仅填充对齐间隙与 RW/BSS 尾部，避免整页预清零。

性能采样若需要完整遍历超时的基线，可在 `/tmp` 使用只延长截止时间的临时 nextest
配置，保持测试集合、线程数和调度权重一致。它不修改仓库默认门禁，也不代替默认
配置下的正确性验收；比较前后的执行时间必须使用同一份采样配置。

### 本地实测记录

本次在 WSL2、12 个逻辑 CPU、`rustc 1.101.0-nightly (8006091eb)` 下，对
`7a05c0a` 的隔离快照与当前实现分别构建，随后测量已有二进制的执行；两侧使用相同
O3 开发配置、测试选择、并发和权重。完整遍历使用上述临时截止时间配置，不计入
Rust 重新编译，也不将插桩耗时混进正常延迟。

| 指标 | 优化前 | 优化后 | 降低 |
| --- | ---: | ---: | ---: |
| 完整套件执行墙钟 | 125.86 s | 101.51 s | 19.3% |
| 完整套件用户态与内核态 CPU 时间合计 | 961.83 s | 753.01 s | 21.7% |
| 完整套件最大单进程 RSS | 518.42 MiB | 512.97 MiB | 1.1% |
| 双目标 aggregate ABI 用例独立执行 | 2.67 s | 2.17 s | 18.7% |
| 同一 ABI 用例最大 RSS | 455.51 MiB | 369.17 MiB | 19.0% |
| 同一 ABI 用例堆分配次数（heaptrack） | 15,404,673 | 7,474,541 | 51.5% |
| 同一 ABI 用例临时分配次数（heaptrack） | 6,288,632 | 1,728,591 | 72.5% |
| 同一 ABI 用例峰值堆（heaptrack） | 345.63 MB | 263.63 MB | 23.7% |

基线 1324 项、优化后 1330 项全部通过；两侧保留原有的 66 项跳过，新增 6 项覆盖
符号编码、CFG 边顺序与分支、位图快照隔离及制品错误隔离。收益来自实际计算与分配减少，
不是改变线程数、权重或覆盖面。RSS 是单进程高水位，不代表并发总内存同比下降。
这是同机单次 A/B，不是跨机器保证，也没有证明首次 Rust 编译耗时降低。

原默认配置的单项 3 秒截止时间在本机仍有超时；减少到 8 个测试槽也未消除该问题，
因此没有据此调整默认调度，也不把完整采样通过写成默认门禁通过。

### 内建共享基底实测

2026-11-27 以 `d6c18cb2ba54b1ac5793627054bb55605830bc0f` 的源码快照为优化前，
与共享基底实现使用逐字节相同的 `pipeline_baseline` harness；两侧均为 `--profile test`
的 O3 配置和 `x86_64-linux` 目标。每个用例单独启动进程、连续六轮，每轮新建 `Compiler`，
不沿用会话 query。计时覆盖完整编译，不包含 Rust 构建；首轮单列，热会话取后五轮中位数。

| 用例 | 首轮前 → 后（µs） | 热会话前 → 后（µs） | 热会话降低 | 最大 RSS 前 → 后（KiB） |
| --- | ---: | ---: | ---: | ---: |
| `minimal-main`（13 B） | 827030 → 812853 | 680979 → 602297 | 11.6% | 316224 → 302180 |
| `std-collections-io`（273 B） | 808268 → 759996 | 681156 → 592068 | 13.1% | 316076 → 302480 |

两侧每轮的完整 LIR 指纹在各自进程内保持相同，跨实现报告的指纹前缀也一致；镜像均为
1880064 B。标准库用例包含集合类型、泛型调用和导入检查，入口仍是空 `main`，不代表
大规模集合程序的后端成本。首轮只有一个样本，不据此声称稳定的冷启动收益；RSS 是每个
六轮进程的高水位。共享基底只在进程内复用，首次解码与会话绑定工作仍然存在。

复现时分别设置 `GUGU_PIPELINE_CASE=minimal-main` 或 `GUGU_PIPELINE_CASE=std-collections-io`、
`GUGU_PIPELINE_REPEATS=6`，运行
`cargo bench -p gugu-compiler --features test-support --profile test --bench pipeline_baseline`；
内存测量用 `/usr/bin/time` 包住已构建的 bench 二进制，不把 Cargo/Rust 编译计入。

### 构建、热路径与测试聚合实测记录

2026-11-27 在同一台 WSL2 宿主机（AMD Ryzen 5 5600 6C/12T、19 GiB RAM、`rustc 1.101.0-nightly`、
`mold 3.0.0`、`cargo-nextest 0.9.143`）上，对比本轮优化前后全量测试的构建产物、增量编译与默认门禁执行。
优化前默认 3 秒门禁因 330 项超时并触发 120 秒全局超时而失败，运行基线采用临时延长超时配置采集完整遍历；
优化后直接运行仓库默认 `.config/nextest.toml`（单项 3 秒、整轮 120 秒、零重试、`fail-fast = true`）全量通过，
所有断言、多目标覆盖、文档围栏与物化等价校验保持不变。

| 指标 | 优化前 | 优化后 | 变化 |
| --- | ---: | ---: | ---: |
| 测试二进制数量 | 29 个 | 14 个 | -51.7% |
| 测试二进制磁盘总占用 | 4,704.9 MiB | 260.8 MiB | -94.5%（18.0×） |
| 空增量构建（`--workspace --no-run`） | 0.62 s | 0.31 s | -50.0% |
| 单集成测试增量编译 / 进程树峰值 RSS | 1.54 s / 1.06 GiB | 0.58 s / 0.49 GiB | -62.3% / -53.8% |
| 叶 crate 增量（`gugu-compiler/src/lib.rs`） | 7.38 s / 7.13 GiB | 1.52 s / 1.90 GiB | -79.4% / -73.4% |
| 核心 crate 级联触碰（`gugu-sema/src/lib.rs`） | 149.08 s（965.21 s CPU） | 14.44 s（38.97 s CPU，增量命中）；全量重编 `gir`→`cli` 约 26–55 s | 显著缩短 |
| 默认 3 秒 / 120 秒门禁状态 | 失败（330 超时 / 120 s 截断） | 全部通过（1073/1073，最慢单项 2.38 s） | 门禁全绿 |
| 全量测试执行墙钟 | 154.56 s（延长超时采样） | 52.37 s（严格默认门禁） | -66.1%（2.95×） |
| 全量测试总 CPU（用户态 + 内核态） | 1,101.34 s（865.82 + 235.52 s） | 208.51 s（171.64 + 36.87 s） | -81.1%（5.28×） |
| 全量测试进程树峰值 RSS | 3,217.1 MiB（3.14 GiB） | 1,847.1 MiB（1.80 GiB） | -42.6% |
| 全量测试次缺页（minor page faults） | 27,414,187 | 11,999,073 | -56.2% |

基线活动测试数为 1,343 项、优化后为 1,073 项（两侧均保留原有 66 项跳过）：用例数减少来自将
多组同域单场景聚合到同进程多入口程序以消除跨进程重复解码与编译，未删减任何契约断言或目标覆盖。
上述数据为同机单次实测，不作为跨机器保证。

### 解释器单次编译实测

2026-12-06 在同一宿主机对比 `ec7e880` 与解释器单次编译实现；两侧使用已构建的 O3
测试二进制、相同 nextest 过滤器与临时诊断配置，并以 `-j 1` 串行执行。12 项样本包括
atomic 三项、coroutine_locals 两项、select_cleanup 两项，以及 managed static 根、
Windows socket 退出、child 自然退出、major collection 与 nested switch trace 各一项。

| 用例 | 优化前 | 优化后 | 降低 |
| --- | ---: | ---: | ---: |
| 12 项执行墙钟合计 | 21.171 s | 12.673 s | 40.1% |
| atomic x64 | 1.635 s | 0.851 s | 48.0% |
| atomic a64 | 2.836 s | 1.597 s | 43.7% |
| coroutine local 初始化 | 1.578 s | 0.811 s | 48.6% |
| select losing channel 清理 | 1.569 s | 0.754 s | 51.9% |
| major collection | 2.732 s | 2.053 s | 24.9% |

这是同机单次 A/B，包含进程启动与测试内部编译，不包含 Rust 构建；诊断配置的单项截止
时间为 20 秒，不能代替仓库默认 3 秒门禁的验收，也不代表完整套件或首次构建的同比收益。

默认调度下的 110 项相关回归执行 44.099 秒，109 项通过，检查两个完整镜像的
`runtime_transactions_defer_poll_but_user_loop_keeps_scheduler_entry` 在 3.064 秒超时；
该项单独执行 2.926 秒通过。它已不补编 runtime，但完整镜像编译仍缺少并发下的三秒余量。
本轮全量检查另在物化复现、文件系统镜像、诊断聚合和文档示例中出现九项单项超时，
并触发 120 秒总截止时间；本项优化不等于默认全量门禁已经通过。

### 抽象状态与 A64 预编译实测

2026-12-06 以 `f982e24` 为基线，在同一宿主机使用已构建的 O3 测试二进制串行测量。
本轮将固定关系改为 owner 共享表与状态成员位图，分支用撤销日志恢复事实，最终证明与
摘要合并重放并消费入口状态；Linux/macOS A64 则安装同源录制的分析、LIR 和机器片段。
Speed/Size 的录制共享前置查询结果，优化策略不同的 LIR 与机器码仍分别生成。

| 用例 | 优化前 | 优化后 | 变化 |
| --- | ---: | ---: | ---: |
| A64 atomic 解释用例 | 1.560 s | 0.866 s | -44.5% |
| A64 dyn trait 完整镜像 | 4.38 s | 1.922 s | -56.1% |
| Linux x64 函数表重录 | 3.793 s | 3.498 s | -7.8% |
| guide_values_handles 文档围栏 | 2.323 s | 2.647 s | +13.9% |

这是单次样本，包含测试内编译、不包含 Rust 构建；镜像基线由同一测试二进制直接运行，
其余由 nextest 串行运行。文档围栏未获得稳定收益，不能把 A64 样本推广为全套加速比例。
最终相关 60 项在临时 20 秒诊断上限下全部通过，合计 39.394 秒。

固定关系表示调整前后的 A64 Linux 重录采样中，抽象分析 inclusive CPU 占比从
22.09% 降至 7.27%，状态复制从 11.85% 降至 4.23%，关系传播未出现相应增长。
最终消费入口态的改动在这次采样之后完成，因此该数据不计它的额外收益。
采样工具的时间换算受宿主影响，只用占比定位热点，不作为墙钟计时；inclusive 父子项
不能相加。剩余较大项是 A64 代码生成 22.46% 和 LIR 构建 19.42%。

新增两平台函数表重录及四项 Speed/Size 镜像等价测试独占调度槽，仍保留原有 3 秒上限。
默认超时配置下以 `--no-fail-fast` 收集结果：六项分别在 2.960–2.963 秒及
2.453–2.587 秒通过；另一次串行诊断中重录为 3.091–3.150 秒，三秒余量仍不足。
全量执行在 120.052 秒截止，788 项通过，8 项单项超时，4 项被全局截止终止，
658 项未运行，原有 66 项跳过保持不变。单项超时来自 x64 两平台的基础表与函数表重录、
Linux/macOS 文件镜像、Windows 网络镜像及 Linux 进程镜像；没有因本轮优化而放宽超时
或删除正确性断言。这两个子系统的优化不等于默认全量门禁已经通过。

另行执行原先 ignored 的 21 项抽象分析回归，19 项通过，两个 `for … break` 下标证明
用例得到 `Unknown`。静态追踪发现 Range 游标是无 HIR 映射的 GIR 临时变量，现有
`write_place`/`place_range` 没有保存它的区间，因而丢失非负下界；这些路径本轮未改动。
尚未重新构建基线运行这两项，不能把静态归因当作历史通过率对比。

### 内建解析与单态化复用实测

2026-12-06 以 `74f6e2e` 为基线，在同一宿主机使用 `--profile test` 的 O3 配置构建
`pipeline_baseline`，随后直接运行二进制，不把 Rust 构建计入。两个用例分别进行五组
基线/优化交替测量，每进程连续两轮、每轮新建 `Compiler`；首轮是进程冷启动，次轮
复用进程内已验证的内建前缀，仍不复用会话 query。表中均为五个样本的中位数。

| 用例与输入规模 | 冷启动前 → 后（µs） | 降低 | 热会话前 → 后（µs） | 降低 |
| --- | ---: | ---: | ---: | ---: |
| `minimal-main`（13 B） | 1075893 → 1026677 | 4.6% | 842803 → 609569 | 27.7% |
| `std-collections-io`（273 B） | 1106729 → 995053 | 10.1% | 779710 → 638130 | 18.2% |

两轮进程的用户态与内核态 CPU 时间合计中位数分别从 1.94 s 降至 1.68 s、从 1.92 s
降至 1.67 s。最大 RSS 中位数分别为 402340 → 408232 KiB、402652 → 408400 KiB，
增加约 1.4%。Linux x64 制品由 86594037 B 增至 108586636 B，Linux A64 制品由
57395339 B 增至 79413831 B；这是持久化完整解析表与实例记录的空间代价。位置压缩为
四个 `u32` 后不再逐节点保存路径，但每个新会话仍须克隆可变 AST 并恢复完整位置。

两侧各轮的 LIR 指纹前缀完全一致：最小程序为 `e05f615a7a8b9c68`，集合/IO 用例为
`3a735d95eaafc4c9`；镜像均为 1015808 B。集合/IO 样例主要检查导入、集合类型与泛型，
入口仍是空 `main`，不能据此推算大型用户程序的收益。复现使用
`GUGU_PIPELINE_CASE=minimal-main` 或 `std-collections-io`、`GUGU_PIPELINE_REPEATS=2`，
每组重新启动已构建的 bench 二进制。这些数据没有证明 Rust 首次构建变快。

工作量回归同时确认：canonical 程序只有用户 `main` 的一个 `InstantiateGir` cell，
内建实例直接安装；用户 impl、harness 和不同目标仍保持隔离。52 项相关回归分两批在
临时串行诊断配置下全部通过，覆盖解析往返与损坏拒绝、会话位置恢复、单态化复用与
隔离、编号、六项物化逐字节等价及全部文档围栏。第一批到达 120 秒外层截止时中断的
用例在第二批完整执行，不把中断计为通过。

最终默认超时与调度配置仅用 `--no-fail-fast` 收集全量结果，在 120.032 s 截止：
711 项通过、31 项单项超时、1 项被全局截止终止，725 项未执行，原有 66 项跳过。
本轮未出现断言失败，超时集中于完整镜像生成、物化表重录和 A64 产物等价检查；
默认全量门禁仍未通过，不能用上述串行诊断或热会话收益替代其验收。

### 前端索引与源码位置实测

2026-12-07 在同一宿主机使用 O3 `test` profile 的 `pipeline_baseline` 对比本轮工作树与
先前预构建的前端版本。每个用例将两侧进程固定到 CPU 1 并交替运行各五次，每进程编译
两个新会话，首轮统计进程冷启动，第二轮统计进程内共享前缀命中；表中为五个样本的中位数。基线二进制
SHA-256 为 `108784bff725a108ede86cdd5e7214c8df0c0f5ff759ee6b52668ca3b167e681`，构建日志未记录
Git SHA；该二进制对应此前前端优化后的工作树。

| 用例 | 冷启动前 → 后（µs） | 降低 | 热会话前 → 后（µs） | 降低 |
| --- | ---: | ---: | ---: | ---: |
| `minimal-main`（13 B） | 685979 → 640741 | 6.6% | 400141 → 366998 | 8.3% |
| `std-collections-io`（273 B） | 696125 → 652331 | 6.3% | 413263 → 377253 | 8.7% |

两用例的 LIR 指纹和镜像大小均与基线一致。`std-collections-io` 主要覆盖导入解析、
集合类型和泛型，入口仍为空 `main`，不能据此推算大型项目收益。运行命令为
`cargo bench -p gugu-compiler --features test-support --profile test --bench pipeline_baseline`；
历史基线的精确 Git revision 无法从二进制元数据复原。

### Comptime 参数路径范围索引实测

2026-12-23 以 `33313dc1` 为基线，在同一 Linux x86_64 云执行环境以 O3 `test` profile
构建同一份 `pipeline_baseline` workload。每侧每个用例单独启动一个 bench 进程，连续 7 轮、每轮新建
`Compiler`；下表取后 6 轮共享进程基底的新会话中位数，RSS 是该进程的峰值（KiB）。未将 Rust
构建计入时间，两侧分组而非交替运行，单次进程冷启动与小幅变化不作稳定收益承诺。

`symbolic-const` 将无关普通标量语句分到小函数，将符号实参调用分到转发函数，`number` 的
具体实参限制为 16 种；从而独立改变模块规模和参数查询次数，而不扩大数组或集中成巨型基本块。
此前集中 4096 条普通语句的单函数试验在基线上触发 LIR poll 插入未收敛，未计入下表；正式
workload 在基线和索引版本中使用同一源码生成方式。

| 用例（普通语句 / 符号调用，输入 B） | 热会话前 → 后（µs） | 降低 | 峰值 RSS 前 → 后（KiB） | 两侧相同 LIR 指纹前缀 / 镜像 B |
| --- | ---: | ---: | ---: | --- |
| `symbolic-const` 4096 / 256，71406 B | 342462 → 322244 | 5.9% | 515872 → 516320 | `70409e97eadd4061` / 1040384 |
| `symbolic-const` 4096 / 32，61642 B | 328052 → 314752 | 4.1% | 509604 → 512560 | `bf10b45d86c62f28` / 1028096 |
| `symbolic-const` 256 / 32，5266 B | 310699 → 303768 | 2.2% | 495060 → 492476 | `06831a2a05a6a9e5` / 1028096 |
| `minimal-main`，13 B | 288593 → 286914 | 0.6% | 487956 → 488184 | `1644373600ab9459` / 1024000 |

每个用例的全部轮次在两侧均成功且各自 LIR 指纹和镜像字节数不变。没有 comptime 参数查询的模块
不建立索引；有查询的模块一次遍历及排序，后续二分并只检查候选范围内的单段路径。测试用
完整 arena 顺序扫描作参照，另覆盖同偏移不同展开、重复和边界范围；不把重叠的大范围查询
宣称为线性。最小程序未见可分辨的热会话回退，RSS 变化不足 0.6%，这些样本不代表全部项目。

复现：`GUGU_PIPELINE_CASE=symbolic-const`、`GUGU_PIPELINE_CONST_FILLER=4096`、
`GUGU_PIPELINE_CONST_CALLS=256`（或上表其它规模）、`GUGU_PIPELINE_REPEATS=7`，执行
`cargo bench -p gugu-compiler --features test-support --profile test --bench pipeline_baseline`；
最小控制使用 `GUGU_PIPELINE_CASE=minimal-main`。峰值由独立进程资源统计取得，不计 Rust 构建。

### 寄存器活跃性算法实测

2026-12-06 以 `ee79d69` 为基线，保留优化前后的同配置 integration 二进制，固定到同一
CPU 后交替执行各五组真实用例；每次启动独立进程，计时包括其编译与断言，不包括 Rust
构建。以下为五个样本的中位数，操作系统文件缓存已由先前验证预热。

| 用例 | 墙钟前 → 后 | 降低 | 用户态＋内核态 CPU 前 → 后 |
| --- | ---: | ---: | ---: |
| `filesystem::filesystem_api_links_linux` | 2.76 → 2.13 s | 22.8% | 2.70 → 2.11 s |
| `materialization_equivalence::linux_function_table_reproduces_materialization` | 3.70 → 3.30 s | 10.8% | 3.69 → 3.29 s |

两项进程峰值 RSS 中位数分别为 522440 → 522596 KiB、855456 → 855592 KiB，基本不变。
独立 CPU 采样中，文件系统用例的共享活跃性分析 inclusive 样本占比由 12.11% 降至
2.45%；该比例含子调用，不能与上层寄存器分配相加。WSL 高频采样的换算秒数受定时器
粒度影响，只用样本比例定位热点，实际收益采用上表未采样进程的计时。

算法按真实事件构造块内区段，用前驱工作栈传播位图，使用线性空间支配树与一次全图
SCC，避免逐块逐值二分、每轮位图分配和逐块找环。自然环成员回溯仍取决于实际访问量，
不能把整次分析宣称为线性时间。独立路径 oracle 验证活跃区段；全部三块有向图及各入口、
嵌套环、不可归约环、不可达分量与重复边对照旧算法，确认循环权重不变。

默认 workspace 运行到 493/1473 项时因三项文件系统镜像用例超过 3 秒停止，490 项通过，
原有 66 项跳过。随后使用现有 CI profile 运行 backend、compiler integration 与文档链接
相关回归，461 项全部通过，执行耗时 69.204 秒，其中包括六项物化逐字节复现。
默认全套门禁仍未通过，单用例收益与相关回归不能代替完整门禁；函数表物化的独立运行
中位数也仍超过 3 秒。本次未修改任何超时时限或删减测试断言。

### 前端全链路深度优化实测

2026-12-07 以 `926ca46` 为基线，在同一宿主机上使用 O3 `dev` 配置的 `pipeline_baseline`
与 `workload_gate` 二进制完成三轮前端全链路深度优化对比（仅修改前端与 ABI 层及内建
`TargetOracle` 身份标识，不改动后端代码生成、镜像布局、容器 schema 或测试断言）。
五目标内建制品（`runtime-x86_64-linux.gbc` SHA-256 `da78d4a44ec21d99b4a5f18d3a5772e34d288b777ea95a42c166f32d56f1eca4`
及其余四平台）、LIR 指纹（`3a735d95eaafc4c9`、`e05f615a7a8b9c68`）与镜像大小
（1015808 B / 1474560 B / 1527808 B）均与基线逐字节一致。

| 指标（`std-collections-io` 273 B / `minimal-main` 13 B / `workload_gate`） | 基线 (`926ca46`) | 优化后（三轮合计） | 变化 |
| --- | ---: | ---: | ---: |
| `std-collections-io` 冷启动（首轮，µs） | 708300 | 516711–551324（中位 551324 / 最优 505181） | -22.2%（最优 -28.7%） |
| `std-collections-io` 热会话（第 3 轮，µs） | 414700 | 143349（中位，最优 135079） | -65.4%（2.89×） |
| `minimal-main` 冷启动（首轮，µs） | 638500 | 524660（中位，最优 500221） | -17.8%（最优 -21.7%） |
| `minimal-main` 热会话（第 3 轮，µs） | 365800 | 142628（中位，最优 133388） | -61.0%（2.57×） |
| `workload_gate` `x86_64-linux`（µs） | 1079900 | 859257（中位，最优 776769） | -20.4%（最优 -28.1%） |
| `workload_gate` `x86_64-windows`（µs） | 1004100 | 835431（中位，最优 756383） | -16.8%（最优 -24.7%） |
| Callgrind `compile_inner` 冷 1 轮（Ir） | 5,376M | 3,339M | -37.9% |
| Callgrind `compile_inner` 2 轮合计（Ir） | 8,945M | 4,379M | -51.0% |
| Callgrind `compile_inner` 热 1 轮（2r − 1r，Ir） | 3,569M | 1,040M（其中后端约 667M，纯前端由 ~2,906M 降至 ~373M） | -70.9%（前端 -87.2%） |
| Heaptrack 2 轮总堆分配次数 | 4,631,789 | 1,801,647 | -61.1% |
| Heaptrack 2 轮临时堆分配次数 | 1,085,848 | 196,674 | -81.9% |

上述墙钟数字为同机五次独立进程样本中位数（`workload_gate` 为三次），不包含 Rust 构建；
热会话峰值 RSS 约 453 MiB（Heaptrack 2 轮峰值堆 332.98 MB，包含进程内共享前缀与 LIR
分区缓存）。复现使用 `GUGU_PIPELINE_CASE=std-collections-io` 或 `minimal-main`、
`GUGU_PIPELINE_REPEATS=3` 运行已构建的 `pipeline_baseline`，以及直接运行 `workload_gate`。

在仓库默认 `.config/nextest.toml`（3 秒单项 / 120 秒总截止）下以 `--no-fail-fast` 运行：
120.112 秒截止时 856 项通过、0 项断言失败、仅 3 项单项超时（`linux_function_table`、
`windows_function_table` 与 `resource_lifecycle_admission_and_directory_contracts`，
较前次 31 项单项超时明显收敛）、4 项被全局截止中止，66 项原有跳过保持不变；默认全套门禁
仍受重型全程序物化与 120 秒总量上限约束，不据此宣称默认门禁已全绿。使用 `/tmp` 仅放宽
截止时间（保持相同测试集、并发线程与调度权重）完整遍历全部 14 个测试二进制：1479/1479 项
全部通过（含原有 66 项跳过），零断言失败，总墙钟 127.632 秒（用户态 310.41 s + 内核态
165.72 s，最大进程树 RSS 920460 KiB）。

### 后端全链路深度优化实测

2026-12-07 以 `7db365c6` 为基线（`rustc 1.100.0 (0ef1bc386 2026-11-09)`，O3 `dev` 配置），
仅修改 `crates/gugu-backend/`（零新外部依赖、保持 `#![forbid(unsafe_code)]`，不触碰前端 crate、
ABI/容器 schema 或任何测试断言），在同一宿主机上使用编译好的独立基线二进制与最终二进制交替执行
A/B 对比（`std-collections-io` 与 `minimal-main` 各 5 组 3 轮交替样本，`workload_gate` 3 组
交替样本；Callgrind 与 Valgrind DHAT 使用相同可执行程序与输入）。五目标内建制品（
`runtime-x86_64-linux.gbc` SHA-256 `da78d4a44ec21d99b4a5f18d3a5772e34d288b777ea95a42c166f32d56f1eca4`、
`runtime-x86_64-windows.gbc` `feacbed7cc23db1eafa1561d454ec9d9aa13aea435861f7f38227b0b012dc139`、
`runtime-x86_64-macos.gbc` `3624fe6c9daf43fc01bd446a3609df9e54698ad02c6ac80fbdd5d1c427a11967`、
`runtime-aarch64-linux.gbc` `3d9fb95cb4c62a63020ab5beb1533693617d5648fe97fc0be4a34e4d549e1c27`、
`runtime-aarch64-macos.gbc` `8b19ea827e57d080ec55819b2a2fbf3d98fe7a0cdf01ec6bd5f4e2a2b3929c26`）、
LIR 指纹（`3a735d95eaafc4c9`、`e05f615a7a8b9c68`）、`workload_gate` action key（`e521f131c634801a`、
`375e01edc3e4b1d9`）及镜像大小（1015808 B / 1474560 B / 1527808 B）均与基线逐字节一致。

| 端到端交替 A/B 指标（同机中位数） | 基线 (`7db365c6`) | 后端优化后 | 变化 |
| --- | ---: | ---: | ---: |
| `std-collections-io` 冷启动 r1（µs） | 1,115,504 | 996,498（最优 970,976） | -10.7% |
| `std-collections-io` 热会话 r2（µs） | 336,037 | 200,824 | -40.2% |
| `std-collections-io` 热会话 r3（µs） | 315,182（最优 310,204） | 197,652（最优 186,819） | -37.3%（最优 -39.8%） |
| `std-collections-io` 3 轮总 CPU（s） | 1.799（u=1.519 / s=0.282） | 1.415（u=1.184 / s=0.240） | -21.4%（user -22.1%） |
| `std-collections-io` Max RSS（KiB） | 453,324 | 444,648 | -8,676 KiB（-8.47 MiB） |
| `minimal-main` 冷启动 r1（µs） | 1,090,566 | 984,884（最优 953,014） | -9.7% |
| `minimal-main` 热会话 r2（µs） | 332,480 | 201,147 | -39.5% |
| `minimal-main` 热会话 r3（µs） | 320,095 | 184,789（最优 182,231） | -42.3% |
| `minimal-main` 3 轮总 CPU（s） | 1.798（u=1.533 / s=0.272） | 1.403（u=1.137 / s=0.268） | -22.0%（user -25.8%） |
| `minimal-main` Max RSS（KiB） | 453,260 | 444,468 | -8,792 KiB（-8.59 MiB） |
| `workload_gate` `x86_64-linux`（µs） | 1,796,450 | 1,537,032（最优 1,522,568） | -14.4% |
| `workload_gate` `x86_64-windows`（µs） | 2,037,395 | 1,644,726（最优 1,558,261） | -19.3% |
| `workload_gate` 总 CPU（s） | 4.233（u=3.091 / s=0.785） | 3.273（u=2.796 / s=0.434） | -22.7%（sys -44.7%） |
| `workload_gate` Max RSS（KiB） | 831,528 | 820,164 | -11,364 KiB（-11.10 MiB） |

| 确定性剖析指标（`std-collections-io`） | 基线 (`7db365c6`) | 后端优化后 | 变化 |
| --- | ---: | ---: | ---: |
| Callgrind 1 轮冷启动总指令数（Ir） | 3,479,424,753 | 3,051,594,066 | -12.30%（-427.83M） |
| Callgrind 2 轮总指令数（Ir） | 4,605,451,662 | 3,570,399,267 | -22.47%（-1,035.05M） |
| Callgrind 热 1 轮（2r − 1r，Ir） | 1,126,026,909 | 518,805,201 | -53.93%（-607.22M） |
| 后端热路径合计（inclusive，Ir） | ~667.41M（占热总计 59.3%） | 23.43M（占热总计 4.52%） | -96.49% |
| ↳ `x64::codegen::build`（热 / 冷，Ir） | 416.40M / 415.59M | 6.15M / 174.40M | -98.52% / -58.04% |
| ↳ `x64::metadata::build_impl`（热 / 冷，Ir） | 134.39M / 134.05M | 2.83M / 51.22M | -97.90% / -61.79% |
| ↳ `reachability::retain`（热 / 冷，Ir） | 80.88M / 80.91M | 7.32M / 11.06M | -90.95% / -86.34% |
| ↳ `gugu_backend::plan`（热，Ir） | 70.70M | 9.24M | -86.93% |
| ↳ `x64::elf::link_world`（热，Ir） | 65.61M | 5.04M | -92.32% |
| ↳ `RuntimeGlueBindings::resolve`（热 / 冷，Ir） | 65.81M / 65.81M | 0.19M / 6.08M | -99.71% / -90.76% |
| ↳ `drop(Option<X64World>)`（热，Ir） | 33.01M | 0.49M | -98.51% |
| Valgrind DHAT 2 轮总堆分配（全局） | 671.36 MB（1,801,648 blks） | 595.57 MB（1,283,372 blks） | -11.29% 字节 / -28.77% 块数 |
| Valgrind DHAT 2 轮总堆分配（后端 inclusive） | 103.19 MB（623,105 blks） | 27.92 MB（104,830 blks） | -72.94% 字节 / -83.18% 块数 |
| Valgrind DHAT 2 轮峰值堆 `t-gmax`（全局 / 后端） | 332.90 MB / 24.01 MB | 325.87 MB / 14.52 MB | -2.11% / -39.52% |
| Valgrind DHAT 2 轮退出驻留 `t-end`（全局 / 后端） | 216.62 MB / 0.03 MB | 231.10 MB / 14.51 MB | +14.49 MB（单槽分区缓存驻留） |

余量与权衡说明：
- 进程内单槽 `X64PartitionSlots` 缓存使 2 轮退出时堆驻留 `t-end` 增加 14.49 MB，但由于扁平池与零拷贝链接大幅压低
  编译期瞬时峰值且切目标前自动驱逐旧槽，全局峰值堆 `t-gmax` 反而降低 7.03 MB，三项基准的操作系统 Max RSS 全部下降
  8.47–11.10 MiB。
- 剩余热编译 23.43M Ir 后端 inclusive 开销中，9.40M Ir 来自后端调用的外部前端函数（`gugu_lir::Validated::retain_instances`
  6.26M、`PlacementWorldV1::counts` 与 `gugu_lir::poll_*` 3.15M），4.49M Ir 来自不可约输出 BLAKE3 摘要（含 1 MiB ELF
  镜像 2.56M 与 metadata section 0.89M 等），**纯非加密后端指令已压至 9.54M Ir（占 518.81M 热总计仅 1.84%，较基线压缩约 70×）**；
  端到端热编译剩余 95.5% 位于未改动的前端 crate。冷启动 `decode_cached` 则主要由 ~25 MB `.gbc` 原始规范字节的不可约
  BLAKE3 指纹校验（~58.0M Ir）主导。
- 复现命令：使用基线与优化后构建的 `pipeline_baseline`（`GUGU_PIPELINE_CASE=std-collections-io` 或 `minimal-main`、
  `GUGU_PIPELINE_REPEATS=3`）与 `workload_gate` 交替对比，并可用 `valgrind --tool=callgrind`（`GUGU_PIPELINE_REPEATS=1`
  与 `2`）和 `valgrind --tool=dhat`（`GUGU_PIPELINE_REPEATS=2`）复现指令数与堆剖析。
- 验证范围：`cargo fmt --all --check`、`cargo clippy -p gugu-backend --all-targets --all-features -- -D warnings
  -D clippy::disallowed_methods -D unfulfilled_lint_expectations`、`cargo clippy --workspace --lib --bins -- -D warnings`、
  `cargo test -p gugu-backend --all-features`（405/405）、`cargo test -p gugu-compiler --test integration`（57/57，含全部 6 项跨目标物化等价复现）、
  `cargo test -p gugu-frontend --lib`（`backend` 47/47、`a64` 37/37、`type_names` 2/2）以及五目标 `.gbc` `sha256sum -c` 均全部通过；
  本机未预装 `cargo-nextest`，未在默认 120 秒截止下重跑完整 workspace 门禁。

### CI 执行与缓存

`.github/workflows/ci.yml` 保留 `Rust checks`、`Rust lint`、mdBook 与
`Gugu executables`。`Rust checks` 与可执行程序验收均使用四平台原生矩阵：
Linux x86_64（`ubuntu-latest`）、Windows x86_64（`windows-2025`）、
Linux aarch64（`ubuntu-24.04-arm`）与 macOS aarch64（`macos-15`）。
矩阵不因某个平台失败而取消其它平台。`Rust checks` 直接由 nextest 构建并运行测试，不再先执行一次
`cargo build --workspace`；普通 CLI 镜像仍由可执行程序验收独立构建。
格式检查、常规 target 的严格 Clippy 检查和全特性测试的编译入口检查在 `Rust lint` 中执行，
与测试并行；`Rust lint` 和 mdBook 只在 Linux x86_64 执行。

`ci/e2e/run.py` 通过 Python 标准库调用编译器和生成程序，显式传入矩阵目标，
处理 Windows 的 `.exe` 后缀及 Unix 执行权限。四平台复用全部既有 fixtures，
标准输出按原始字节比较，预期输出文件固定以 LF 检出；Unicode 规范化数据仍按
分片启动独立进程并合并输出。单次编译限时 180 秒，单次执行限时 30 秒，
临时镜像和缓存随验收结束清理。原生 aarch64-macos 遇到意外负退出码时，清理前记录原镜像 SHA256，并以同一镜像、实参和环境执行一次 LLDB batch 诊断；禁用 LLDB 初始化脚本，保留 ASLR，限时 45 秒。故障日志独立记录停止原因、PC、SP、FP、LR、runtime 保留寄存器、镜像 slide、有限反汇编与回溯，最多保留调试器输出的首尾共 32 KiB 并明确标记截断，不输出进程环境或任意内存内容。指定 `--crash-dir` 时，复制原镜像并保留诊断日志；CI 只在 macOS 验收失败时上传这些诊断文件，保留 7 天，不上传缓存或其它产物。诊断失败不改变原始失败。执行器自身的判定测试使用进程替身，不运行真实子进程。

变更分流只把 `docs/` 和 `book.toml` 视为纯文档输入。PR 按整个 PR 相对目标分支的
差异判断，`master` push 按本次 push 前后的差异判断；混合变更、工作流、Cargo
配置、源码、资源和 fixtures 变更都执行完整 Rust 测试、lint 与可执行程序验收。
纯文档变更仍执行 mdBook、`docs_links` 和 `filesystem_tests::docs_examples::`
下的全部检查，包括围栏登记完整性与代码示例编译、输出验证，不能只构建书籍。

Rust job 使用 `Swatinem/rust-cache` 缓存 Cargo 依赖，使用 sccache 的 GitHub Actions
后端按编译输入复用可缓存的编译结果，`CARGO_INCREMENTAL=0`；不依赖跨 checkout 的
源码 mtime 复用 workspace target，也不把缓存命中当作跳过当前检查的依据。
优化不降低 Rust 优化等级、不修改 nextest 的并发权重、超时或测试集合。

耗时比较必须区分冷缓存与热缓存，并分别记录测试编译、测试执行、lint 和 E2E
的耗时；并行 lint 会增加同时运行的 runner 数量，不能把关键路径缩短等同于
总计算量等比例下降。缓存失效与未命中仍执行同一套真实构建和检查。

## 已登记 workload

| bench | 覆盖面 | 指标 |
| --- | --- | --- |
| `workload_gate` | 双目标端到端编译（channel/select、I/O、FFI 混合源）、owner return 的 direct 与 radix routing profile、分配-归还 pacing | 编译 µs、镜像 B、action key、发布/消费 item/µs、remote hop、单次发布尾 µs |
| `pipeline_baseline` | 冷流水线地板、最小用户源、`std.collections`/`std.io` 类型与导入检查 | 每轮 elapsed µs、输入 B、LIR 指纹、镜像 B；区分首次与热进程的新会话 |
| `coroutine_context` | context switch 机器片段往返 | switch/restore 计数值 |
| `morestack_entry`、`stackmap_walk` | 栈增长入口、栈图遍历 | 片段正确性与代价 |
| `x64_encoding`、`x64_select`、`x64_frame` | 编码/选指/帧布局吞吐 | 每千条 µs |
| `linux_pie`、`resource_release` 等 | 镜像布局、release exactly-once | 校验不变量 + 吞吐 |

## routing profile 代价确认

`workload_gate` 用 `gugu-runtime-world` 的确定性 `RawWorld` 同一份实现跑 direct 与 radix 两种 routing profile：direct 不分配 bucket、remote hop 恒为 0；radix 固定 `2^k` bucket 分层、记录 `remote_return_hops` 与 staging flush 次数。两种模式都必须满足 exactly-once 消费（`consumed == published`）且 pending bytes 清零，吞吐差异即 profile 的实际代价，不允许用 profile 切换宣称优化。

GC pause、remark/evacuation、cache hit 与 RSS 的记录随各归口 bench 扩展；未登记的测量不进入调参依据。
