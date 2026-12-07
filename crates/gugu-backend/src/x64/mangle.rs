//! 内部符号 mangling：同一 `CompilerIdentity` 镜像内使用 `__gugu_<kind>_<64 hex>`。
//!
//! C import/export 与 `Symbol::External` 使用源名、不加前缀。跨 fragment 的 veneer
//! 由镜像写出阶段处理，本模块不生成。

use std::sync::OnceLock;

use crate::hash::hash_domain;
use crate::lir::body::{Body, RuntimeCall, Symbol};

/// 内部函数符号：`__gugu_fn_` + `body.instance` 的 64 hex。
pub fn mangle_function(body: &Body) -> String {
    mangle_instance(&body.instance)
}

/// 同一函数实例的规范符号；runtime 绑定改变导出名时仍须保留内部直接调用地址。
pub fn mangle_instance(instance: &[u8; 32]) -> String {
    mangle("fn", instance)
}

/// 零分配判断符号名是否等于 `mangle_instance(instance)`。
pub(crate) fn matches_instance(symbol: &str, instance: &[u8; 32]) -> bool {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let Some(hex) = symbol.strip_prefix("__gugu_fn_") else {
        return false;
    };
    let bytes = hex.as_bytes();
    if bytes.len() != 64 {
        return false;
    }
    for (i, &byte) in instance.iter().enumerate() {
        if bytes[i * 2] != HEX[usize::from(byte >> 4)]
            || bytes[i * 2 + 1] != HEX[usize::from(byte & 15)]
        {
            return false;
        }
    }
    true
}

/// 缓存的 `Symbol::TypeRecords` 符号名。
pub(crate) fn type_records_symbol() -> &'static str {
    static SYMBOL: OnceLock<String> = OnceLock::new();
    SYMBOL.get_or_init(|| mangle("const", &hash_domain("gugu-type-records-v1", b"records")))
}

/// 缓存的 `Symbol::TypeNames` 符号名。
pub(crate) fn type_names_symbol() -> &'static str {
    static SYMBOL: OnceLock<String> = OnceLock::new();
    SYMBOL.get_or_init(|| mangle("const", &hash_domain("gugu-type-names-v1", b"names")))
}

/// 闭世界全部声明 runtime glue 符号的进程级无锁只读缓存，避免热路径反复 BLAKE3、堆分配或加锁。
pub(crate) fn runtime_cached(name: &'static str) -> &'static str {
    static KNOWN: OnceLock<foldhash::HashMap<&'static str, &'static str>> = OnceLock::new();
    let table = KNOWN.get_or_init(|| {
        let mut map = foldhash::HashMap::with_capacity_and_hasher(160, Default::default());
        for glue in super::glue::declared_glue_names().chain([
            "rt0_start",
            "main_return",
            "coroutine_enter",
            "morestack_mailbox",
            "morestack_or_poll",
            "safepoint_slow",
            "foreign_dispatch",
            "foreign_dirty_dispatch",
            "net_call",
            "resolver_symbol",
            "environment_symbol",
            "startup_call",
            "process_call",
            "process_worker",
            "panic_resume",
        ]) {
            map.entry(glue).or_insert_with(|| -> &'static str {
                Box::leak(mangle_runtime(glue).into_boxed_str())
            });
        }
        map
    });
    if let Some(&sym) = table.get(name) {
        return sym;
    }
    static EXTRA: OnceLock<std::sync::Mutex<foldhash::HashMap<&'static str, &'static str>>> =
        OnceLock::new();
    let mut map = EXTRA
        .get_or_init(|| std::sync::Mutex::new(foldhash::HashMap::default()))
        .lock()
        .expect("runtime 符号缓存锁中毒");
    if let Some(&sym) = map.get(name) {
        return sym;
    }
    let leaked: &'static str = Box::leak(mangle_runtime(name).into_boxed_str());
    map.insert(name, leaked);
    leaked
}

/// 内部符号：按 LIR `Symbol` 种类编码。
pub fn mangle_symbol(symbol: &Symbol) -> String {
    match symbol {
        Symbol::Instance(key) => mangle("fn", key),
        Symbol::FunctionAdapter {
            target,
            has_environment,
        } => mangle_instance(&crate::lir::function_adapter::key(target, *has_environment)),
        Symbol::External { name, .. } => name.clone(),
        Symbol::Global { key, .. } => mangle("static", key),
        Symbol::TypeDescriptor(key) => mangle("const", key),
        Symbol::TypeRecords => type_records_symbol().to_owned(),
        Symbol::TypeNames => type_names_symbol().to_owned(),
        Symbol::Vtable {
            interface,
            concrete,
        } => mangle_vtable(*interface, *concrete),
        Symbol::Data(index) => mangle("const", &data_key(*index)),
    }
}

/// 将 LIR 符号格式化到复用缓冲（外部符号与类型池常量直接借用），避免校验路径逐条堆分配。
pub(crate) fn mangle_symbol_into<'a>(symbol: &'a Symbol, buf: &'a mut String) -> &'a str {
    match symbol {
        Symbol::External { name, .. } => name.as_str(),
        Symbol::TypeRecords => type_records_symbol(),
        Symbol::TypeNames => type_names_symbol(),
        Symbol::Instance(key) => write_mangle(buf, "fn", key),
        Symbol::FunctionAdapter {
            target,
            has_environment,
        } => {
            let key = crate::lir::function_adapter::key(target, *has_environment);
            write_mangle(buf, "fn", &key)
        }
        Symbol::Global { key, .. } => write_mangle(buf, "static", key),
        Symbol::TypeDescriptor(key) => write_mangle(buf, "const", key),
        Symbol::Vtable {
            interface,
            concrete,
        } => {
            let mut bytes = [0_u8; 64];
            bytes[..32].copy_from_slice(interface);
            bytes[32..].copy_from_slice(concrete);
            let key = hash_domain("gugu-vtable-symbol-v1", &bytes);
            write_mangle(buf, "vtable", &key)
        }
        Symbol::Data(index) => {
            let key = data_key(*index);
            write_mangle(buf, "const", &key)
        }
    }
}

fn write_mangle<'a>(buf: &'a mut String, kind: &str, key: &[u8; 32]) -> &'a str {
    let hex = hex_bytes(key);
    buf.clear();
    buf.reserve(7 + kind.len() + 1 + 64);
    buf.push_str("__gugu_");
    buf.push_str(kind);
    buf.push('_');
    buf.push_str(std::str::from_utf8(&hex).expect("十六进制字符恒为 ASCII"));
    buf.as_str()
}

/// runtime glue：`__gugu_runtime_<name>` 的稳定哈希。
pub fn mangle_runtime(name: &str) -> String {
    mangle(
        "runtime",
        &hash_domain("gugu-runtime-symbol-v1", name.as_bytes()),
    )
}

/// runtime glue 的完整 `Symbol`：key 与 mangled 名同源，symbol 去重不依赖二次哈希。
pub fn runtime_symbol(name: &str) -> Symbol {
    let key = hash_domain("gugu-runtime-symbol-v1", name.as_bytes());
    Symbol::External {
        key,
        name: mangle("runtime", &key),
    }
}

/// `RuntimeCall` 的 runtime `Symbol`。
pub fn runtime_call_symbol(call: RuntimeCall) -> Symbol {
    runtime_symbol(runtime_call_name(call))
}

/// 编译器生成体（宽整除/memcpy 等）的稳定名哈希。
pub fn mangle_glue(name: &str) -> String {
    mangle("glue", &hash_domain("gugu-glue-symbol-v1", name.as_bytes()))
}

/// 编译器生成体的完整 `Symbol`；key 与 mangled 名同源。
pub fn glue_symbol(name: &str) -> Symbol {
    let key = hash_domain("gugu-glue-symbol-v1", name.as_bytes());
    Symbol::External {
        key,
        name: mangle("glue", &key),
    }
}

fn mangle_vtable(interface: [u8; 32], concrete: [u8; 32]) -> String {
    let mut bytes = [0_u8; 64];
    bytes[..32].copy_from_slice(&interface);
    bytes[32..].copy_from_slice(&concrete);
    let key = hash_domain("gugu-vtable-symbol-v1", &bytes);
    mangle("vtable", &key)
}

/// 256 字节→双字符小写十六进制查表，每次查表直接产出 2 字节，省去位移与掩码运算。
const HEX_PAIRS: [[u8; 2]; 256] = {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut table = [[0_u8; 2]; 256];
    let mut i = 0;
    while i < 256 {
        table[i] = [HEX[i >> 4], HEX[i & 15]];
        i += 1;
    }
    table
};

/// 将 32 字节键编码为 64 字节小写 ASCII 十六进制，避免逐字符 push 检查。
#[inline]
pub(crate) fn hex_bytes(key: &[u8; 32]) -> [u8; 64] {
    let mut buf = [0_u8; 64];
    for (i, &byte) in key.iter().enumerate() {
        let pair = HEX_PAIRS[usize::from(byte)];
        buf[i * 2] = pair[0];
        buf[i * 2 + 1] = pair[1];
    }
    buf
}

/// 将 64 字节小写 ASCII 十六进制零分配解码为 32 字节键。
#[inline]
pub(crate) fn decode_hex_32(hex: &str) -> Option<[u8; 32]> {
    let bytes = hex.as_bytes();
    if bytes.len() != 64 {
        return None;
    }
    let nibble = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    };
    let mut out = [0_u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = (nibble(bytes[i * 2])? << 4) | nibble(bytes[i * 2 + 1])?;
    }
    Some(out)
}

fn mangle(kind: &str, key: &[u8; 32]) -> String {
    let hex = hex_bytes(key);
    let mut out = String::with_capacity(7 + kind.len() + 1 + 64);
    out.push_str("__gugu_");
    out.push_str(kind);
    out.push('_');
    out.push_str(std::str::from_utf8(&hex).expect("十六进制字符恒为 ASCII"));
    out
}

fn data_key(index: u32) -> [u8; 32] {
    hash_domain("gugu-const-data-v1", &index.to_le_bytes())
}

/// 常量数据块的镜像符号名。下标是**全局**数据池下标（见 `codegen::DataPool`）。
pub fn const_symbol(index: u32) -> String {
    const CACHED_COUNT: usize = 256;
    static CACHE: OnceLock<Box<[Box<str>]>> = OnceLock::new();
    if (index as usize) < CACHED_COUNT {
        let table = CACHE.get_or_init(|| {
            (0..CACHED_COUNT)
                .map(|i| mangle("const", &data_key(i as u32)).into_boxed_str())
                .collect::<Vec<_>>()
                .into_boxed_slice()
        });
        return table[index as usize].as_ref().to_owned();
    }
    mangle("const", &data_key(index))
}

pub fn runtime_call_name(call: RuntimeCall) -> &'static str {
    match call {
        RuntimeCall::ValueCopy => "value_copy",
        RuntimeCall::ValuePublish => "value_publish",
        RuntimeCall::ValueDrop => "value_drop",
        RuntimeCall::ValueForget => "value_forget",
        RuntimeCall::CowSnapshot => "cow_snapshot",
        RuntimeCall::ValueTransfer => "value_transfer",
        RuntimeCall::ForeignCopy => "foreign_copy",
        RuntimeCall::ValueRepeat => "value_repeat",
        RuntimeCall::ResourceAcquire => "resource_acquire",
        RuntimeCall::ResourceRelease => "resource_release",
        RuntimeCall::ResourceTransfer => "resource_transfer",
        RuntimeCall::ResourceFinalize => "resource_finalize",
        RuntimeCall::ChannelNew => "channel_new",
        RuntimeCall::ChannelClose => "channel_close",
        RuntimeCall::ChannelSend => "channel_send",
        RuntimeCall::ChannelReceive => "channel_receive",
        RuntimeCall::ChannelTrySend => "channel_try_send",
        RuntimeCall::ChannelTryRecv => "channel_try_recv",
        RuntimeCall::JoinWait => "join_wait",
        RuntimeCall::JoinPanic => "join_panic",
        RuntimeCall::PanicTake => "panic_take",
        RuntimeCall::Yield => "yield",
        RuntimeCall::Spawn => "spawn",
        RuntimeCall::SelectCommit { .. } => "select_commit",
        RuntimeCall::Concat => "concat",
        RuntimeCall::StringCompare => "string_compare",
        RuntimeCall::Utf8Boundary => "utf8_boundary",
        RuntimeCall::Panic => "panic",
        RuntimeCall::DeferPush => "defer_push",
        RuntimeCall::CoroutineLocal => "coroutine_local",
        RuntimeCall::StaticRootRegister => "static_root_register",
        RuntimeCall::DeferAction => "defer_action",
        RuntimeCall::DeferEnvironment => "defer_environment",
        RuntimeCall::DeferPop => "defer_pop",
        RuntimeCall::BlockingIo { .. } => "blocking_io",
        RuntimeCall::ArenaNew => "gc_arena_new",
        RuntimeCall::ArenaAlloc => "gc_arena_alloc",
        RuntimeCall::ArenaAllocSync => "gc_arena_alloc_sync",
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn instance_symbols_preserve_leading_zeroes_and_both_hex_nibbles() {
        let key = std::array::from_fn(|index| [0x00, 0x0f, 0x10, 0xff][index % 4]);
        assert_eq!(
            super::mangle_instance(&key),
            concat!(
                "__gugu_fn_",
                "000f10ff000f10ff000f10ff000f10ff",
                "000f10ff000f10ff000f10ff000f10ff"
            )
        );
    }
}
