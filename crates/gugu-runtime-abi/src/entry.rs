//! rt0 与镜像内 runtime 之间的启动边界：参数块 word 目录与启动载荷布局。
//!
//! rt0 是 writer 生成的机器码，镜像 runtime 是 Gugu 源；两侧只能靠这一份描述对齐。载荷由
//! writer 放在「rt0 完成后仍可写」的保留区，地址字段同时登记为相对重定位，由 rt0 在算完
//! 加载偏移后补写；`Rt0Payload` 与 `std/runtime/coroutine.gg` 的同名结构逐字段交叉校验。

use std::mem::{offset_of, size_of};

/// rt0 参数块的固定 word 目录；rt0 机器码、两个 writer 与 Gugu 侧镜像 runtime 共用。
pub mod rt0_params {
    /// 参数块总 word 数。
    pub const WORDS: usize = 16;
    /// 参数块字节数。
    pub const BYTES: u64 = (WORDS * 8) as u64;
    /// 链接期 `AT_PHDR` 基线；rt0 用它算加载偏移。
    pub const BIAS_BASELINE: usize = 0;
    /// 相对重定位表 VA。
    pub const RELOC_TABLE: usize = 1;
    /// 相对重定位条数。
    pub const RELOC_COUNT: usize = 2;
    /// rt0 在切换前收尾的只读区 VA（重定位表与 GOT 所在范围）。
    pub const PROTECT_VA: usize = 3;
    /// 只读区字节数；保留可写区在这段范围之外。
    pub const PROTECT_LEN: usize = 4;
    /// 用户 `main` 入口。
    pub const ENTRY: usize = 5;
    /// rt0 启动时装入 `r14` 的值：初始协程槽地址，供 prologue 栈检查读 `stack_check`。
    pub const BOOT_R14: usize = 6;
    /// 初始 `r15`（`LogicalProcessor*`）。
    pub const PROCESSOR: usize = 7;
    /// 镜像 runtime 入口 `rt0_start`；未绑定时为 0，rt0 走直调 `main` 的过渡路径。
    pub const RT0_START: usize = 8;
    /// 启动载荷 VA。
    pub const PAYLOAD_VA: usize = 9;
    /// 启动载荷字节数。
    pub const PAYLOAD_LEN: usize = 10;
    /// 初始协程槽 VA（可写保留区，零初始化）。
    pub const INITIAL_SLOT: usize = 11;
    /// runtime 状态区 VA（可写保留区，零初始化），首部是 `MorestackMailbox`。
    pub const RUNTIME_STATE: usize = 12;
    /// 子协程入口片段 `coroutine_enter` 的链接期地址。
    pub const COROUTINE_ENTER: usize = 13;
}

/// 初始协程槽保留字节数；两个 writer 共用同一份预约。
pub const INITIAL_SLOT_BYTES: u64 = 128;
/// 状态区末尾为未处理的分离 panic 单独保留一个计数字。
pub const RUNTIME_STATE_BYTES: u64 = state::DETACHED_PANICS + 8;

/// runtime 状态区各槽偏移；rt0、调度器、片段、镜像 runtime 与 collector 共用这一份契约。
///
/// 首部是 `MorestackMailbox`（0..104），随后是 payload/加载偏移/主协程冷记录。
/// 调度、回调、回溯与分离 panic 记账各自独占存储。
pub mod state {
    use super::RUNTIME_STATE_BYTES;

    /// `MorestackMailbox` 起点（也是状态区起点）。
    pub const MAILBOX: u64 = 0;
    /// payload 地址槽：rt0 写入 `block.payload_va + bias`。
    pub const PAYLOAD: u64 = 112;
    /// 加载偏移槽：rt0 写入地址修正量。
    pub const BIAS: u64 = 120;
    /// 主协程冷记录。
    pub const COLD: u64 = 128;
    /// panic 记录起点：message/len/path/path_len/line/column 六个字。
    pub const PANIC_MESSAGE: u64 =
        COLD + size_of::<super::super::coroutine::CoroutineCold>() as u64;
    /// 调度器返回原因：0 morestack、1 主动让出、2 协程返回。
    pub const REASON: u64 = PANIC_MESSAGE + 48;
    /// GC coordinator 指针；与 panic 区、原因槽都不重叠。
    pub const COORDINATOR: u64 = REASON + 8;
    /// 外部回调控制区，独占 coordinator 后的 raw 字节。
    pub const CALLBACK: u64 = COORDINATOR + 8;
    /// 当前展开的回溯缓冲区：已记帧数之后是镜像名称地址、长度和相对 PC 三字记录。
    pub const PANIC_TRACE: u64 = CALLBACK + super::super::callback::CONTROL_BYTES as u64;
    pub const PANIC_TRACE_CAPACITY: u64 = 32;
    pub const PANIC_TRACE_FRAME_BYTES: u64 = 24;
    pub const PANIC_TRACE_BYTES: u64 = 8 + PANIC_TRACE_CAPACITY * PANIC_TRACE_FRAME_BYTES;
    /// 该计数持续到进程退出，不能复用临时展开槽或回调队列锁。
    pub const DETACHED_PANICS: u64 = PANIC_TRACE + PANIC_TRACE_BYTES;
    /// 状态区字节数。
    pub const BYTES: u64 = RUNTIME_STATE_BYTES;
}

const _: () = {
    // 邮箱之后是 payload/bias 两个空闲字，冷记录必须落在它们之后。
    assert!(state::MAILBOX == 0);
    assert!(
        state::MAILBOX + size_of::<super::coroutine::MorestackMailbox>() as u64 <= state::PAYLOAD
    );
    assert!(state::PAYLOAD + 8 == state::BIAS);
    assert!(state::BIAS + 8 <= state::COLD);
    // 冷记录之后是 panic 六字记录，原因槽与 coordinator 各自独占一个字。
    assert!(
        state::COLD + size_of::<super::coroutine::CoroutineCold>() as u64 == state::PANIC_MESSAGE
    );
    assert!(state::PANIC_MESSAGE + 48 <= state::REASON);
    assert!(state::REASON + 8 == state::COORDINATOR);
    assert!(state::COORDINATOR + 8 == state::CALLBACK);
    assert!(state::CALLBACK + super::callback::CONTROL_BYTES as u64 == state::PANIC_TRACE);
    assert!(state::PANIC_TRACE + state::PANIC_TRACE_BYTES == state::DETACHED_PANICS);
    assert!(state::DETACHED_PANICS + 8 == state::BYTES);
};

/// rt0 交给镜像 runtime 的启动载荷；rt0 在其中写回加载偏移，其余字段由 writer 预置为链接期值。
#[repr(C, align(8))]
pub struct Rt0Payload {
    /// 载荷版本。
    pub revision: u64,
    /// 用户 `main` 的镜像内入口。
    pub main_entry: u64,
    /// 初始协程槽地址。
    pub initial_slot: u64,
    /// runtime 状态区地址（首部为 `MorestackMailbox`）。
    pub runtime_state: u64,
    /// rt0 写回的加载偏移；载荷整体落在可写保留区，参数块保持只读。
    pub bias: u64,
    /// main 返回哨兵片段地址；main 的返回槽预植这个地址。
    pub main_return: u64,
    /// 栈图节地址；Linux 已由 rt0 重定位，PE 是 RVA。
    pub stackmap: u64,
    /// 函数 RVA 的基址；Linux 已由 rt0 重定位，PE 是 RVA。
    pub fragment_base: u64,
    /// 栈图节字节数。
    pub stackmap_len: u64,
    /// 统一展开节地址；Linux 已重定位，PE 是 RVA。
    pub unwind: u64,
    /// 统一展开节字节数。
    pub unwind_len: u64,
    /// 类型段地址；Linux 已由 rt0 重定位，PE 是 `.gugutyp` RVA。
    pub gc_types: u64,
    /// 类型段字节数。
    pub gc_types_len: u64,
    /// GC metadata blob 地址；Linux 已由 rt0 重定位，PE 是 `.ggmeta` RVA。
    pub gc_meta: u64,
    /// GC metadata blob 字节数。
    pub gc_meta_len: u64,
    /// rt0 动态捕获的 native 环境块地址；不做 image bias，镜像内保持 0。
    pub boot_environment: u64,
    /// Linux 初始 argc；Windows 固定为 0，由目标 cfg 解释 argv。
    pub boot_argc: u64,
    /// Linux 初始 argv 或 Windows 原始 UTF-16 命令行；native 地址不重定位。
    pub boot_argv: u64,
}

impl Rt0Payload {
    /// 当前载荷版本；布局变化必须递增。
    pub const REVISION: u64 = 5;

    /// 载荷字节数。
    pub fn bytes() -> u64 {
        u64::try_from(size_of::<Self>()).expect("载荷适配u64")
    }
}

/// rt0 发布的启动期 GC 配置；字段只含 raw 数值与 native 环境块地址。
#[repr(C, align(8))]
pub struct GcStartupConfig {
    pub gc_target: u64,
    pub memory_limit: u64,
    pub flags: u64,
    pub environment: u64,
}

const _: () = assert!(size_of::<GcStartupConfig>() == 32);

/// rt0 参数块的 Rust 视图；word 顺序即 `rt0_params` 的常量目录，Gugu 侧 `runtime/core.gg`
/// 的 `Rt0Params` 逐项交叉校验。
#[repr(C, align(8))]
pub struct Rt0Params {
    /// 链接期 `AT_PHDR` 基线。
    pub bias_baseline: u64,
    /// 相对重定位表 VA。
    pub reloc_table: u64,
    /// 相对重定位条数。
    pub reloc_count: u64,
    /// rt0 收尾的只读范围 VA。
    pub protect_va: u64,
    /// 只读范围字节数。
    pub protect_len: u64,
    /// 用户 `main` 入口。
    pub entry: u64,
    /// rt0 启动时装入 `r14` 的值（初始协程槽）。
    pub boot_r14: u64,
    /// 初始 `r15`（`LogicalProcessor*`）。
    pub processor: u64,
    /// 镜像 runtime 入口 `rt0_start`；未绑定时为 0。
    pub rt0_start: u64,
    /// 启动载荷 VA。
    pub payload_va: u64,
    /// 启动载荷字节数。
    pub payload_len: u64,
    /// 初始协程槽 VA。
    pub initial_slot: u64,
    /// runtime 状态区 VA。
    pub runtime_state: u64,
    /// 保留 word。
    pub reserved_13: u64,
    /// 保留 word。
    pub reserved_14: u64,
    /// 保留 word。
    pub reserved_15: u64,
}

const _: () = {
    assert!(size_of::<Rt0Params>() == 128 && align_of::<Rt0Params>() == 8);
    assert!(offset_of!(Rt0Params, entry) == 5 * 8);
    assert!(offset_of!(Rt0Params, rt0_start) == 8 * 8);
    assert!(offset_of!(Rt0Params, payload_va) == 9 * 8);
    assert!(offset_of!(Rt0Params, initial_slot) == 11 * 8);
};

const _: () = {
    assert!(size_of::<Rt0Payload>() == 144 && align_of::<Rt0Payload>() == 8);
    assert!(offset_of!(Rt0Payload, main_entry) == 8);
    assert!(offset_of!(Rt0Payload, initial_slot) == 16);
    assert!(offset_of!(Rt0Payload, runtime_state) == 24);
    assert!(offset_of!(Rt0Payload, bias) == 32);
    assert!(offset_of!(Rt0Payload, main_return) == 40);
    assert!(offset_of!(Rt0Payload, stackmap) == 48);
    assert!(offset_of!(Rt0Payload, fragment_base) == 56);
    assert!(offset_of!(Rt0Payload, stackmap_len) == 64);
    assert!(offset_of!(Rt0Payload, unwind) == 72);
    assert!(offset_of!(Rt0Payload, unwind_len) == 80);
    assert!(offset_of!(Rt0Payload, gc_types) == 88);
    assert!(offset_of!(Rt0Payload, gc_types_len) == 96);
    assert!(offset_of!(Rt0Payload, gc_meta) == 104);
    assert!(offset_of!(Rt0Payload, gc_meta_len) == 112);
    assert!(offset_of!(Rt0Payload, boot_environment) == 120);
    assert!(offset_of!(Rt0Payload, boot_argc) == 128);
    assert!(offset_of!(Rt0Payload, boot_argv) == 136);
};
