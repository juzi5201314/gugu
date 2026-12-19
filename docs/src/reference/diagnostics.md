# 诊断码

稳定诊断码 `E####` 按签发域分段。例如遇到 `warning[E0056]`，运行 `gugu explain E0056` 查询该编号；知道对应 lint 名时也可以查询名称。不需要进入项目目录。完整规则见各诊断对应的规范章节；本表是索引。

不记得编号时，用 `gugu explain --list` 查看当前编译器的完整目录。编辑器可以一次读取 `gugu explain --list --format json` 的 `entries`，按 `code` 或非空的 `lint` 查找对应的 `description`，无需逐条启动命令。

`explain` 为所有已登记代码和 lint 提供触发条件与处理建议；`--format json` 的 `description` 与文本说明相同。`large_copy`、`unused_must_use`、`missing_docs` 分别对应 `E0056`、`E0061`、`E0063`；`unused`、`dead_code` 和三个命名 lint 对应 `E0064`–`E0068`，均可用代码或原名称查询。要查看可查名称与对应编号，运行 `gugu help explain`。`bad_initialism`、`long_line` 和 `use_order` 只接受名称，没有独立诊断码。

## 源码与词法（E0001–E0019）

| 码 | 含义 |
| --- | --- |
| `E0001`–`E0008` | 源文件不可读、缺入口、bootstrap 结构、非法 UTF-8/BOM、非法逻辑路径、span 越界、文件过大 |
| `E0009`–`E0019` | 词法：未闭合字面量/块注释/属性括号、非法转义/数字/记号、未知属性、非法 Unicode scalar、C 串内嵌 0、非法字节字符、非法 f-string 说明 |

定义见[词法结构](../spec/lexical.md)。

## 解析、名称与类型（E0020–E0047）

模块、名称解析、类型检查与接口诊断；保留名/私有 std 模块占用报 `E0031`，平台原语未在 unsafe 块调用报 `E0041`。见[声明与模块](../spec/declarations.md)、[类型系统](../spec/types.md)、[标准库](../spec/standard-library.md)。

`E0041` 可以表示[函数调用](../spec/functions.md)的实参数量不符。例如方法 `fn plus(self: &Self, x: int) int`，写成 `c.plus()` 提示需要 1 个、实际提供 0 个；写成 `Counter::plus(&c)` 提示需要 2 个、实际提供 1 个。

`E0042` 表示[模式](../spec/patterns.md)不合法或 `match` 未穷尽。遇到“构造器 `Some` 仍有未覆盖的值”时，先看有没有守卫。例如只有 `Some(x) if x > 0` 和 `None` 两臂，会漏掉 `Some(0)`。在守卫臂之后补上 `Some(_)` 可以处理其余值；放在前面会让后面的守卫臂不再被选中。

`E0047` 表示编译期求值执行了 panic。除了显式的 `panic(...)`，整数的 `/`、`%` 遇到零除数、移位量为负或整数加、减、乘、取负超出操作数类型的范围也会触发。检查实际执行到的运算和输入值，复合赋值遵循同样规则。晚期常量在被调用函数内出错时，优先指向函数内的右操作数、取负表达式或 `panic(...)` 调用。

## comptime 与单态化（E0048–E0055）

| 码 | 含义 |
| --- | --- |
| `E0048` | `expansion-cycle`：宏展开环 |
| `E0049` | `expansion-limit`：展开预算耗尽或非法预算值 |
| `E0050` | `expansion-fragment-mismatch`：片段与期望类别不符 |
| `E0051` | `macro-boundary-error`：宏显式报错 |
| `E0052`/`E0053` | 单态化不收敛 / 实例总数超限 |
| `E0054` | comptime 阶段越界使用 |
| `E0055` | GIR 结构、清理序列或效果区域违反内部不变量 |

见[编译期执行](../spec/comptime.md)与[程序与编译模型](../spec/program-model.md)。

## lint 与风格（E0056–）

| 码 | 含义 |
| --- | --- |
| `E0056` | lint `large_copy`：按值位结构体 >64B，默认 warn，可 `#[allow]` |
| `E0063` | lint `missing_docs`：模块缺少 `//!` 文档，或公开声明缺少 `///` 文档 |
| `E0064` | lint `unused`：绑定、参数或导入未读取 |
| `E0065` | lint `dead_code`：模块私有声明未引用 |
| `E0066` | lint `non_snake_case`：值或模块名不符合 snake_case |
| `E0067` | lint `non_upper_camel_case`：类型或变体名不符合 UpperCamelCase |
| `E0068` | lint `non_screaming_case`：常量或静态名不符合 SCREAMING_SNAKE_CASE |

lint 级别 `allow`/`warn`/`deny`/`forbid` 规则见[格式化与代码风格](../spec/format-style.md)与[测试](../spec/testing.md)。

如何提升 `unused` 的级别并只允许一个形参，见[让未使用的参数阻止编译](../guide/getting-started.md#unused-lint-scope)。

## 运行时报告

fatal、`main` 返回 `Err` 与未处理 panic 的报告格式由 `GUGU_RUNTIME_DIAGNOSTICS` 控制（`text`/`json`/`both`），字段见[运行时与运维语义](../spec/runtime.md)。
