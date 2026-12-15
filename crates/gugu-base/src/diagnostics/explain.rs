use super::DiagnosticCode;

impl DiagnosticCode {
    /// 返回诊断的触发条件与处理建议，供文本和机器可读查询共用。
    pub fn description(self) -> &'static str {
        match self {
            Self::SourceRead => "无法读取源码文件。请检查文件是否存在、路径是否正确以及读取权限。",
            Self::MissingMain => {
                "可执行目标缺少 main 入口。请声明顶层 fn main，或检查生成入口的宏与 cfg 条件。"
            }
            Self::MalformedSource => {
                "源码树含无法识别的结构。请按诊断检查模块文件布局，移除不支持的符号链接等输入。"
            }
            Self::InvalidUtf8 => "源码不是合法 UTF-8。请将文件转换为 UTF-8 编码后重新编译。",
            Self::SourceBom => "源码以 BOM 开头。请保存为不带 BOM 的 UTF-8 文件。",
            Self::InvalidSourcePath => {
                "源码逻辑路径无效。请使用合法的模块相对路径，避免越出源码根目录。"
            }
            Self::SpanOutOfBounds => {
                "诊断源范围越出源码边界，这是编译器内部错误。请报告源码与最小复现。"
            }
            Self::SourceTooLarge => "单个源码文件超过 u32 字节范围。请将源码拆分为多个模块。",
            Self::LexUnterminated => {
                "字面量或属性括号未闭合。请补齐对应引号或括号，并检查转义与换行。"
            }
            Self::LexUnterminatedComment => "块注释未闭合。请为每个 /* 补齐对应的 */。",
            Self::LexInvalidEscape => {
                "字面量包含未知或非法转义。请使用该字面量支持的转义，字面反斜杠需要转义。"
            }
            Self::LexInvalidNumeric => "数字字面量格式非法。请检查基数、数字、指数和下划线位置。",
            Self::LexInvalidToken => {
                "输入无法形成合法记号。请删除非法字符，或改用语言支持的表达式写法。"
            }
            Self::LexUnknownAttribute => "属性名未登记。请检查拼写并使用受支持的属性。",
            Self::LexInvalidAttributeArg => {
                "属性参数形状非法。请按对应属性的要求修改参数类型、数量或取值。"
            }
            Self::LexInvalidUnicodeScalar => {
                "字符或转义不是合法 Unicode 标量。请避开代理码点和超出 U+10FFFF 的值。"
            }
            Self::LexCStringNul => {
                "C 字符串包含内嵌零字节。请移除该字节，或使用带显式长度的字节序列。"
            }
            Self::LexInvalidByteChar => {
                "字节字符没有恰好表示一个字节。请使用单字节字符或合法的字节转义。"
            }
            Self::LexInvalidFormatSpec => {
                "f-string 的静态格式说明非法。请检查冒号后的对齐、宽度、精度与格式码。"
            }
            Self::ParseUnexpected => {
                "当前位置出现不允许的记号。请根据主诊断检查表达式、声明与分隔符。"
            }
            Self::ParseExpected => {
                "缺少语法要求的记号。请在诊断位置补齐指定标识符、分隔符或关键字。"
            }
            Self::ParseUnclosed => "语法分隔符未闭合。请配对圆括号、方括号和花括号。",
            Self::ParseInvalidPrecedence => {
                "比较或区间运算违反非结合规则。请用括号明确分组，或将链式比较改为逻辑组合。"
            }
            Self::ParseInvalidPlace => {
                "赋值左侧不是可写位置。请赋值给绑定、字段、下标或合法的解引用位置。"
            }
            Self::ParseInvalidSelectArm => {
                "select 分支不是支持的 send、recv、wait 或默认分支。请按 select 语法改写分支。"
            }
            Self::ParseImplementationLimit => {
                "解析深度或 AST 规模超过实现上限。请拆分过深的表达式或过大的源码单元。"
            }
            Self::CfgInvalidPredicate => {
                "cfg 条件含未知键、值或非法组合。请核对目标条件与已声明的 feature。"
            }
            Self::ModuleInvalidPath => {
                "模块文件路径不符合规范。请检查模块目录、文件名及源码根目录边界。"
            }
            Self::ModuleNotFound => "use 引用的模块不存在。请检查模块文件、依赖声明与路径拼写。",
            Self::ModulePathCaseMismatch => {
                "模块路径与声明的大小写不一致。请统一 use 路径、文件名和模块声明的大小写。"
            }
            Self::ReservedName => {
                "声明使用了编译器保留名称。请重命名该声明或模块，避免占用保留的 std 路径。"
            }
            Self::DuplicateDefinition => {
                "同一作用域和命名空间存在重名定义。请移除重复项或为其中一项改名。"
            }
            Self::ImportCycle => "导入或再导出形成循环。请调整模块依赖方向，拆开循环引用。",
            Self::PrivateImport => {
                "use 尝试跨模块访问私有项。请使用公开接口，或显式公开允许外部访问的项。"
            }
            Self::ImportNotFound => "模块中不存在所导入的项。请检查名称拼写、cfg 条件和依赖版本。",
            Self::ImportConflict => "导入名称与已有定义或导入冲突。请使用 as 别名或移除重复导入。",
            Self::DefinitionHashCollision => {
                "不同定义路径产生相同稳定摘要，这是编译器内部错误。请报告相关定义与最小复现。"
            }
            Self::InvalidType => {
                "类型形成、布局、类型实参或推断约束非法，也可能没有适用的方法。请检查声明、trait 约束和调用参数，必要时补充明确的类型标注。"
            }
            Self::RecursiveType => "类型递归导致无限大小。请用句柄等间接引用打断按值递归。",
            Self::InvalidDeclaration => {
                "声明、绑定或初始化数据流不合法。请检查声明约束，确保绑定在读取前已初始化。"
            }
            Self::InvalidExpression => {
                "表达式或控制流不满足类型与作用域要求。调用实参数量不符时，请对照括号内的实参；点号接收者不计入数量。也请检查操作数、返回类型和 break、continue、return 的位置。"
            }
            Self::InvalidPattern => {
                "模式结构不合法或 match 未穷尽。请检查模式的字段与绑定，并补齐遗漏分支。带守卫的臂不计入覆盖，因为守卫可能为假。例如 Some(x) if x > 0 不能代替 Some(_)。"
            }
            Self::InvalidLetElse => {
                "let-else 不满足模式或发散约束。请使用合法模式，并让 else 分支通过 return、break 或 panic 等退出。"
            }
            Self::InvalidMainSignature => {
                "main 的签名不符合入口要求。请按程序模型声明合法参数与返回类型。"
            }
            Self::ComptimeCapability => {
                "comptime 调用了未登记能力或进入未获准的执行域。请使用当前阶段允许的操作并显式声明所需能力。"
            }
            Self::ComptimeBudget => {
                "comptime 求值耗尽 fuel、heap 或递归预算。请减少求值工作量，检查终止条件，必要时调整允许的预算。"
            }
            Self::ComptimePanic => {
                "comptime 求值执行了 panic。请修复触发条件，并检查常量输入和边界。"
            }
            Self::ExpansionCycle => {
                "同一宏展开键再次进入当前展开栈。请消除递归展开环，确保展开参数或终止条件推进。"
            }
            Self::ExpansionLimit => {
                "源码宏展开预算耗尽或 expansion_limit 非法。请检查递归展开，并使用合法预算。"
            }
            Self::ExpansionFragmentMismatch => {
                "宏生成的片段类别与插入位置不符。请让宏返回该位置要求的表达式、语句或声明片段。"
            }
            Self::MacroBoundaryError => {
                "源码宏在边界返回 Err。请按宏提供的错误消息修改输入或宏实现。"
            }
            Self::MonoDivergence => {
                "沿实例化调用链的单态化无法收敛。请消除不断扩大类型或 comptime 参数的递归实例化。"
            }
            Self::MonoInstanceLimit => {
                "单态化实例总数超过实现上限。请减少类型与 comptime 参数组合，复用已有实例。"
            }
            Self::LateComptime => {
                "late 值越过类型冻结阶段边界。请将影响类型或布局的计算放在允许的更早阶段。"
            }
            Self::GirInvariant => {
                "GIR 结构、清理序列或效果区域违反内部不变量。请报告编译器版本、目标与最小复现。"
            }
            Self::LargeCopy => {
                "lint large_copy：按值传递超过 64 字节的位结构体。请考虑引用传递；有意复制时可配置该 lint 的级别。"
            }
            Self::LirInvariant => {
                "LIR SSA、ABI、内存链或效果区域违反内部不变量。请报告编译器版本、目标与最小复现；正常源码不应触发此错误。"
            }
            Self::RuntimeRawInvariant => {
                "runtime raw 契约或发布序列违反内部不变量。请报告编译器版本、目标与最小复现。"
            }
            Self::ResourceInvariant => {
                "资源值越过资源域边界进入 managed region。请让资源留在所属资源域，通过允许的接口传递数据。"
            }
            Self::BackendInvariant => {
                "机器片段、指令编码或后端验证违反内部不变量。请报告编译器版本、目标架构与最小复现。"
            }
            Self::UnusedMustUse => {
                "lint unused_must_use：忽略了要求处理的值。请处理 Option、Result 或返回值；明确忽略时使用显式丢弃写法。"
            }
            Self::RuntimeGlueBinding => {
                "runtime glue 绑定缺失或签名不匹配。请使用匹配的编译器与运行时产物；仍失败时报告最小复现。"
            }
            Self::MissingDocs => {
                "lint missing_docs：公开项缺少有意义的文档。请为公开模块补充 //! 文档，为公开声明补充 /// 文档；级别由 manifest lints 表控制。"
            }
            Self::Unused => "lint unused：绑定、参数或导入从未被读取；明确不用时以 `_` 开头命名。",
            Self::DeadCode => {
                "lint dead_code：模块私有函数、静态值或类型从未被引用；请移除无用声明或引用它。"
            }
            Self::NonSnakeCase => {
                "lint non_snake_case：函数、方法、参数、绑定、字段或模块名应使用 snake_case。"
            }
            Self::NonUpperCamelCase => {
                "lint non_upper_camel_case：类型、trait、枚举和变体名应使用 UpperCamelCase。"
            }
            Self::NonScreamingCase => {
                "lint non_screaming_case：const 和 static 名应使用 SCREAMING_SNAKE_CASE。"
            }
        }
    }
}
