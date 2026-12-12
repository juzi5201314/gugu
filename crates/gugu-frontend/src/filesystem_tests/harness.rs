//! 进程内执行生产 LIR；仅在分配、调度和系统边界注入确定性替身。
use super::{Boundary, Compilation, interpret_traced, root_trace};
use crate::lir::body::{Body, CallTarget, Op, RuntimeCall, Symbol};
use std::collections::HashMap;
pub(super) fn word(memory: &[u8], at: u64) -> u64 {
    u64::from_le_bytes(memory[at as usize..at as usize + 8].try_into().unwrap())
}
pub(super) fn put(memory: &mut [u8], at: u64, value: u64) {
    memory[at as usize..at as usize + 8].copy_from_slice(&value.to_le_bytes());
}

/// 资源协议直接调用的入口；依赖和关闭回调适配器由同一次编译的实际引用闭包补齐。
pub(super) const RESOURCE_ENTRIES: &[(&str, &str)] = &[
    ("std/runtime/fs_platform.gg", "ensure_pool"),
    ("std/runtime/value.gg", "value_transfer"),
    ("std/runtime/shared.gg", "shared_new_table"),
    ("std/runtime/shared.gg", "gc_shared_alloc"),
    ("std/runtime/shared.gg", "gc_resolve_shared_handle"),
    ("std/runtime/shared.gg", "gc_shared_access_begin"),
    ("std/runtime/shared.gg", "gc_shared_access_end"),
    ("std/runtime/shared.gg", "shared_payload"),
    ("std/runtime/shared.gg", "shared_sweep"),
    ("std/runtime/shared.gg", "shared_trim"),
];

pub(super) fn runtime_bodies() -> (&'static crate::frontend::hir::Module, &'static [Body]) {
    runtime_bodies_for(super::TargetName::X86_64Linux)
}

pub(super) fn runtime_bodies_for(
    target: super::TargetName,
) -> (&'static crate::frontend::hir::Module, &'static [Body]) {
    let output = runtime_program(target);
    (
        output.hir.as_ref().unwrap().module(),
        output.lir.as_ref().unwrap().bodies(),
    )
}

/// 仅直接测试 runtime 的场景使用；有用户程序的解释器直接消费该程序的完整编译结果。
pub(super) fn runtime_program(target: super::TargetName) -> &'static Compilation {
    use std::sync::OnceLock;
    static LINUX_X64: OnceLock<Compilation> = OnceLock::new();
    static WINDOWS_X64: OnceLock<Compilation> = OnceLock::new();
    static MACOS_X64: OnceLock<Compilation> = OnceLock::new();
    static LINUX_A64: OnceLock<Compilation> = OnceLock::new();
    static MACOS_A64: OnceLock<Compilation> = OnceLock::new();

    let slot = match target {
        super::TargetName::X86_64Linux => &LINUX_X64,
        super::TargetName::X86_64Windows => &WINDOWS_X64,
        super::TargetName::X86_64Macos => &MACOS_X64,
        super::TargetName::Aarch64Linux => &LINUX_A64,
        super::TargetName::Aarch64Macos => &MACOS_A64,
    };
    slot.get_or_init(|| {
        let output = super::Compiler::shared()
            .for_interpreter(RESOURCE_ENTRIES)
            .compile_to_lir(super::CompileRequest::single_file(
                "main.gg",
                include_str!("fixtures/main_unit.gg"),
                target,
            ));
        assert!(output.is_success(), "{:?}", output.diagnostics().items());
        output
    })
}

type ParkHook = fn(&mut Harness<'_>, &mut Vec<u8>);
type NativeHook = fn(&mut Harness<'_>, u64, u64, &mut Vec<u8>);
type BridgeHook = fn(&mut Harness<'_>, &[u64], &mut Vec<u8>) -> Vec<u64>;
type CallHook = fn(&mut Harness<'_>, &CallTarget, &[u64], &mut Vec<u8>) -> Option<Vec<u64>>;
type MachineHook =
    fn(&mut Harness<'_>, crate::runtime::RuntimeMachineOp, &[u64], &mut Vec<u8>) -> Vec<u64>;

pub(super) struct Harness<'a> {
    pub(super) root_frames: Option<root_trace::Frames>,
    pub(super) collect_hook: Option<ParkHook>,
    pub(super) gc_objects: std::collections::BTreeMap<u64, usize>,
    pub(super) gc_descriptors: std::collections::BTreeMap<u64, [u8; 32]>,
    pub(super) bodies: HashMap<[u8; 32], &'a Body>,
    pub(super) heap: usize,
    sizes: HashMap<[u8; 32], u64>,
    static_data: HashMap<([u8; 32], u32), u64>,
    vtables: HashMap<&'a str, (&'a [u8], Option<u64>)>,
    vtable_relocations: &'a [crate::backend::x64::codegen::BlobRelocation],
    pub(super) names: HashMap<[u8; 32], (&'a str, &'a str)>,
    pub(super) globals: HashMap<[u8; 32], u64>,
    pub(super) script: std::collections::VecDeque<(u64, u64, u64)>,
    pub(super) calls: Vec<(u64, Vec<u64>)>,
    pub(super) woken: Vec<u64>,
    pub(super) close_requests: Vec<Vec<u64>>,
    pub(super) park_hook: Option<ParkHook>,
    pub(super) current: u64,
    pub(super) now: u64,
    pub(super) clock_step: u64,
    pub(super) native_hook: Option<NativeHook>,
    pub(super) bridge_hook: Option<BridgeHook>,
    pub(super) call_hook: Option<CallHook>,
    pub(super) allocations: HashMap<u64, u64>,
    pub(super) freed: Vec<(u64, u64)>,
    pub(super) machine_hook: Option<MachineHook>,
    pub(super) block_budget: usize,
    functions: Vec<[u8; 32]>,
    pub(super) metadata: Option<crate::frontend::gc::GcMetadataBundle>,
    type_section: u64,
    pub(super) type_pools: [u64; 2],
    resources: Vec<(u64, [u8; 32])>,
    scheduled: Vec<Option<([u8; 32], Vec<u64>)>>,
}
impl<'a> Harness<'a> {
    pub(super) fn reset_for_next_call(&mut self, memory: &mut [u8]) {
        let used = self.heap.min(memory.len());
        memory[..used].fill(0);
        self.heap = 4096;
        self.globals.clear();
        self.static_data.clear();
        for (_, address) in self.vtables.values_mut() {
            *address = None;
        }
        self.script.clear();
        self.calls.clear();
        self.woken.clear();
        self.close_requests.clear();
        self.allocations.clear();
        self.freed.clear();
        self.functions.clear();
        self.type_section = 0;
        self.type_pools = [0; 2];
        self.resources.clear();
        self.scheduled.clear();
    }
    pub(super) fn new(output: &'a Compilation) -> Self {
        let mut harness = Self::from_bodies(
            output.hir.as_ref().unwrap().module(),
            output.lir.as_ref().unwrap().bodies(),
        );
        harness.set_sizes(output.gir.as_ref().unwrap());
        if let Some(world) = output.x64_world() {
            harness.vtable_relocations = &world.blob_relocations;
            harness.vtables = world
                .constants
                .iter()
                .filter(|(name, _)| name.starts_with("__gugu_vtable_"))
                .map(|(name, bytes)| (name.as_str(), (bytes.as_slice(), None)))
                .collect();
        }
        harness
    }
    pub(super) fn set_sizes(&mut self, gir: &crate::frontend::gir::GirWorldV1) {
        self.sizes = gir
            .concrete
            .iter()
            .flat_map(|body| &body.types)
            .filter_map(|ty| ty.layout.map(|layout| (ty.key, layout.size)))
            .collect();
    }
    fn types(&mut self, memory: &mut [u8]) -> u64 {
        if self.type_section == 0 {
            let bytes = self
                .metadata
                .as_ref()
                .expect("真实类型表")
                .type_section
                .len();
            self.type_section = self.allocate(memory, bytes);
            let at = usize::try_from(self.type_section).unwrap();
            memory[at..at + bytes].copy_from_slice(&self.metadata.as_ref().unwrap().type_section);
        }
        self.type_section
    }
    /// 调用方已撤去全部根；回收事件只选择对象，释放动作仍解释生产 value program。
    pub(super) fn collect_unreachable_resources(&mut self, memory: &mut Vec<u8>) {
        for (address, key) in std::mem::take(&mut self.resources) {
            let base = self.types(memory);
            let index = self
                .metadata
                .as_ref()
                .unwrap()
                .world
                .types
                .iter()
                .position(|entry| entry.type_key == key)
                .unwrap();
            let descriptor = base
                + crate::runtime::gc_metadata_section::descriptor_offset(
                    u32::try_from(index).unwrap(),
                );
            self.invoke(
                "std/runtime/value.gg",
                "resource_finalize",
                &[address, descriptor],
                memory,
            );
        }
    }
    pub(super) fn from_bodies(hir: &'a crate::frontend::hir::Module, bodies: &'a [Body]) -> Self {
        let definitions: HashMap<_, _> = hir
            .definitions
            .iter()
            .filter_map(|definition| {
                let location = definition.location.as_ref()?;
                Some((
                    definition.key,
                    (
                        hir.sources[location.source as usize].path.as_str(),
                        definition.name.as_str(),
                    ),
                ))
            })
            .collect();
        Self {
            root_frames: None,
            collect_hook: None,
            gc_objects: Default::default(),
            gc_descriptors: Default::default(),
            names: bodies
                .iter()
                .filter_map(|body| {
                    definitions
                        .get(&body.owner)
                        .map(|name| (body.instance, *name))
                })
                .collect(),
            globals: HashMap::new(),
            static_data: HashMap::new(),
            vtables: HashMap::new(),
            vtable_relocations: &[],
            script: Default::default(),
            calls: vec![],
            woken: vec![],
            close_requests: vec![],
            park_hook: None,
            current: 128,
            now: 1000,
            clock_step: 0,
            native_hook: None,
            bridge_hook: None,
            call_hook: None,
            scheduled: Vec::new(),
            allocations: HashMap::new(),
            freed: Vec::new(),
            machine_hook: None,
            block_budget: 8192,
            metadata: None,
            type_section: 0,
            type_pools: [0; 2],
            resources: Vec::new(),
            functions: Vec::new(),
            bodies: bodies.iter().map(|b| (b.instance, b)).collect(),
            heap: 4096,
            sizes: HashMap::new(),
        }
    }
    pub(super) fn invoke(
        &mut self,
        module: &str,
        name: &str,
        args: &[u64],
        memory: &mut Vec<u8>,
    ) -> Vec<u64> {
        let body = self
            .names
            .iter()
            .find_map(|(key, &(path, candidate))| {
                let body = self.bodies[key];
                let extra = usize::from(body.signature.sret.is_some())
                    + usize::from(body.name.ends_with("$function"));
                (path == module
                    && candidate == name
                    && body.params(body.entry).len() == args.len() + extra + 1)
                    .then_some(body)
            })
            .unwrap_or_else(|| panic!("缺少 {module}::{name} 的 {} 参数入口", args.len()));
        let args: Vec<_> = body
            .name
            .ends_with("$function")
            .then_some(0)
            .into_iter()
            .chain(args.iter().copied())
            .collect();
        if let Some((bytes, _, _)) = body.signature.sret {
            let at = self.allocate(memory, bytes as usize);
            let arguments: Vec<_> = std::iter::once(at).chain(args.iter().copied()).collect();
            assert!(self.run(body, &arguments, memory).is_empty());
            (0..bytes)
                .step_by(8)
                .map(|offset| word(memory, at + offset))
                .collect()
        } else {
            self.run(body, &args, memory)
        }
    }
    pub(super) fn allocate(&mut self, memory: &mut [u8], bytes: usize) -> u64 {
        let at = self.heap;
        self.heap = (at + bytes.max(1)).next_multiple_of(16);
        assert!(self.heap < memory.len(), "固定测试堆容量");
        memory[at..self.heap].fill(0);
        at as u64
    }
    fn function(&mut self, entry: [u8; 32]) -> u64 {
        let index = self
            .functions
            .iter()
            .position(|value| *value == entry)
            .unwrap_or_else(|| {
                self.functions.push(entry);
                self.functions.len() - 1
            });
        u64::try_from(index + 1).unwrap()
    }
    pub(super) fn function_body(&self, address: u64) -> &'a Body {
        self.bodies[&self.functions[usize::try_from(address).unwrap() - 1]]
    }
    /// 与入口片段同样独立推进两组寄存器，检查跨创建者栈帧的间接按值实参。
    pub(super) fn spawn_arguments(&self, body: &Body, args: &[u64], memory: &[u8]) -> Vec<u64> {
        use crate::lir::body::{Provenance, Type};
        use crate::runtime::coroutine_pack as pack;
        let mut integer = 0;
        let mut float = 0;
        let mut parameters = Vec::with_capacity(body.signature.parameters.len());
        for (index, parameter) in body.signature.parameters.iter().enumerate() {
            if matches!(parameter.ty, Type::F32 | Type::F64) {
                let offset = pack::coroutine_pack_float_offset(float);
                float += 1;
                let bits = word(memory, args[1] + offset as u64);
                parameters.push(if parameter.ty == Type::F32 {
                    bits & u64::from(u32::MAX)
                } else {
                    bits
                });
                continue;
            }
            let offset = pack::coroutine_pack_integer_offset(integer);
            let bits = word(memory, args[1] + offset as u64);
            if let Some((_, descriptor, bytes)) = body
                .signature
                .by_value
                .iter()
                .find(|(position, _, _)| *position as usize == index)
            {
                assert_eq!(
                    (args[2] >> pack::coroutine_pack_trace_shift(integer)) & 7,
                    1
                );
                assert_eq!(parameter.provenance, Some(Provenance::GcInterior));
                if self.root_frames.is_some() {
                    assert_eq!(self.gc_descriptors.get(&bits), Some(descriptor));
                    assert_eq!(self.gc_objects[&bits], *bytes as usize);
                }
            }
            integer += 1;
            parameters.push(bits);
        }
        parameters
    }
    pub(super) fn run_scheduled(&mut self, index: usize, memory: &mut Vec<u8>) {
        let (key, args) = self.scheduled[index].take().expect("任务只执行一次");
        assert!(
            self.run(self.bodies[&key], &args, memory).is_empty(),
            "此调度脚本只运行单位返回任务"
        );
    }
    pub(super) fn run(&mut self, body: &Body, args: &[u64], memory: &mut Vec<u8>) -> Vec<u64> {
        assert_eq!(
            body.params(body.entry).len() - 1,
            args.len(),
            "函数 {} 参数 {:?}，签名 {:?}",
            body.name,
            args,
            body.signature
        );
        let frames = self.root_frames.clone();
        let block_budget = self.block_budget;
        interpret_traced(
            body,
            args,
            memory,
            &mut |target, args, memory| {
                if let Boundary::Call(call) = target
                    && let Some(result) = self
                        .call_hook
                        .and_then(|hook| hook(self, call, args, memory))
                {
                    return result;
                }
                match target {
                    Boundary::Call(CallTarget::Instance(instance)) => {
                        match self.names.get(instance).copied() {
                            // 与逐字段 GcWriteBarrier 相同：此处只模拟平坦内存，跨代回写由资源解释器验证。
                            Some(("std/runtime/barrier.gg", "remember_transfer")) => return vec![],
                            Some(("std/runtime/control.gg", "collect"))
                                if self.collect_hook.is_some() =>
                            {
                                self.collect_hook.unwrap()(self, memory);
                                return vec![];
                            }
                            Some(("std/runtime/roots.gg", "gc_types_section"))
                                if self.metadata.is_some() =>
                            {
                                return vec![self.types(memory)];
                            }
                            Some((
                                "std/runtime/fs_platform.gg",
                                "raw_allocate" | "control_allocate",
                            ))
                            | Some(("std/runtime/native_memory.gg", "allocate")) => {
                                let at = self.allocate(memory, usize::try_from(args[0]).unwrap());
                                assert!(self.allocations.insert(at, args[0]).is_none());
                                return vec![at];
                            }
                            Some(("std/runtime/fs_platform.gg", "raw_free" | "control_free"))
                            | Some(("std/runtime/native_memory.gg", "release")) => {
                                assert_eq!(self.allocations.remove(&args[0]), Some(args[1]));
                                self.freed.push((args[0], args[1]));
                                return vec![];
                            }
                            Some((
                                "std/runtime/network_service.gg",
                                "install" | "install_resolver" | "install_process",
                            )) => return vec![],
                            Some((
                                "std/runtime/net_dispatch.gg",
                                "install_transport" | "install_timer",
                            )) => return vec![],
                            Some(("std/runtime/fs_platform.gg", "await_close")) => {
                                if word(memory, args[0] + 8) & 8 == 0 {
                                    self.park_hook.expect("关闭调度事件")(self, memory);
                                }
                                assert_ne!(word(memory, args[0] + 8) & 8, 0);
                                return vec![word(memory, args[0] + 88)];
                            }
                            Some(("std/runtime/scheduler.gg", "park_current")) => {
                                self.park_hook.expect("固定调度事件")(self, memory);
                                return vec![];
                            }
                            Some(("std/runtime/scheduler.gg", "ready_hot")) => {
                                self.woken.push(args[0]);
                                return vec![];
                            }
                            Some(("std/runtime/fs_platform.gg", "enqueue_close")) => {
                                self.close_requests.push(args.to_vec());
                                return vec![];
                            }
                            Some(("std/runtime/fs_platform.gg", "native_call")) => {
                                return self.bridge_hook.expect("原生 worker 脚本")(
                                    self, args, memory,
                                );
                            }
                            _ => {}
                        }
                        let next = self.bodies[instance];
                        self.run(next, args, memory)
                    }
                    Boundary::Machine(crate::runtime::RuntimeMachineOp::CurrentSlot) => {
                        vec![self.current]
                    }
                    Boundary::Machine(crate::runtime::RuntimeMachineOp::MonotonicNanos) => {
                        let now = self.now;
                        self.now += self.clock_step;
                        vec![now]
                    }
                    Boundary::Machine(crate::runtime::RuntimeMachineOp::ResolverSymbol) => {
                        vec![args[0] + 100]
                    }
                    Boundary::Machine(
                        crate::runtime::RuntimeMachineOp::NetCall
                        | crate::runtime::RuntimeMachineOp::ProcessCall,
                    ) => {
                        let (op, result, error) =
                            self.script.pop_front().expect("固定平台脚本外调用");
                        assert_eq!(args[0], op);
                        let request = args[1];
                        self.calls.push((
                            op,
                            (0..9)
                                .map(|index| word(memory, request + index * 8))
                                .collect(),
                        ));
                        put(memory, request + 72, result);
                        put(memory, request + 80, error);
                        if let Some(hook) = self.native_hook {
                            hook(self, op, request, memory);
                        }
                        vec![result]
                    }
                    Boundary::Storage(Op::SymbolAddr(Symbol::Global { key, bytes, .. })) => {
                        let heap = &mut self.heap;
                        let at = *self.globals.entry(*key).or_insert_with(|| {
                            let at = *heap;
                            *heap = (at + *bytes as usize + 8).next_multiple_of(16);
                            assert!(*heap < memory.len());
                            memory[at..*heap].fill(0);
                            at as u64
                        });
                        vec![at]
                    }
                    Boundary::Storage(Op::SymbolAddr(
                        symbol @ (Symbol::Instance(_) | Symbol::FunctionAdapter { .. }),
                    )) => {
                        let entry = match symbol {
                            Symbol::Instance(key) => *key,
                            Symbol::FunctionAdapter {
                                target,
                                has_environment,
                            } => crate::lir::function_adapter::key(target, *has_environment),
                            _ => unreachable!(),
                        };
                        vec![self.function(entry)]
                    }
                    Boundary::Indirect { code } => {
                        let key = self.functions[usize::try_from(args[code] - 1).unwrap()];
                        let arguments: Vec<_> = args
                            .iter()
                            .enumerate()
                            .filter_map(|(index, &value)| (index != code).then_some(value))
                            .collect();
                        self.run(self.bodies[&key], &arguments, memory)
                    }
                    Boundary::Vtable { slot, dispatch } => {
                        use crate::backend::x64::abi::Dispatch;
                        let table = match dispatch {
                            Dispatch::Lane(index) => args[index as usize],
                            Dispatch::Pairs(index) => word(memory, args[index as usize] + 8),
                        };
                        let code = word(memory, table + 8 + u64::from(slot) * 8);
                        let key = self.functions[usize::try_from(code - 1).unwrap()];
                        self.run(self.bodies[&key], args, memory)
                    }
                    Boundary::Call(CallTarget::Runtime(RuntimeCall::Spawn)) => {
                        let key = self.functions[usize::try_from(args[0] - 1).unwrap()];
                        let body = self.bodies[&key];
                        assert!(body.signature.sret.is_none());
                        let lanes = self.spawn_arguments(body, args, memory);
                        self.scheduled.push(Some((key, lanes)));
                        vec![u64::try_from(self.scheduled.len()).unwrap()]
                    }
                    Boundary::Call(CallTarget::Runtime(RuntimeCall::JoinWait)) => {
                        assert_eq!(args[1], 0, "单位返回没有载荷槽");
                        let index = usize::try_from(args[0] - 1).unwrap();
                        if self.scheduled[index].is_some() {
                            self.run_scheduled(index, memory);
                        }
                        vec![1]
                    }
                    // `JoinWait` 完成后编译器无条件调用 `join_panic`；解释器调度的协程
                    // 不会 panic（panic 传播即测试失败），因此固定返回 0。
                    Boundary::Call(CallTarget::Runtime(RuntimeCall::JoinPanic)) => vec![0],
                    Boundary::Call(CallTarget::Runtime(RuntimeCall::Panic)) => {
                        if self.root_frames.is_some() {
                            std::panic::panic_any(root_trace::InterpretedPanic);
                        }
                        let start = usize::try_from(args[0]).unwrap();
                        let length = usize::try_from(args[1]).unwrap();
                        let message = String::from_utf8_lossy(&memory[start..start + length]);
                        panic!(
                            "Runtime(Panic): {message} ({}:{})",
                            args[args.len() - 2],
                            args[args.len() - 1]
                        );
                    }
                    Boundary::Call(CallTarget::Runtime(RuntimeCall::StringCompare)) => {
                        self.invoke("std/text.gg", "string_compare", args, memory)
                    }
                    Boundary::Call(CallTarget::Runtime(RuntimeCall::Concat)) => {
                        let result = self.invoke("std/text.gg", "concat", &args[1..], memory);
                        for (index, value) in result.into_iter().enumerate() {
                            put(memory, args[0] + index as u64 * 8, value);
                        }
                        vec![]
                    }
                    Boundary::Call(CallTarget::Runtime(RuntimeCall::Utf8Boundary)) => {
                        self.invoke("std/text.gg", "utf8_boundary", args, memory)
                    }
                    Boundary::Call(CallTarget::Runtime(RuntimeCall::StaticRootRegister)) => self
                        .invoke(
                            "std/runtime/scheduler.gg",
                            "static_root_register",
                            args,
                            memory,
                        ),
                    Boundary::Call(CallTarget::Runtime(call))
                        if self.metadata.is_some()
                            && matches!(
                                call,
                                RuntimeCall::ResourceAcquire
                                    | RuntimeCall::ResourceRelease
                                    | RuntimeCall::ResourceTransfer
                                    | RuntimeCall::ResourceFinalize
                                    | RuntimeCall::ValueCopy
                                    | RuntimeCall::ValuePublish
                                    | RuntimeCall::ValueDrop
                                    | RuntimeCall::ValueForget
                                    | RuntimeCall::ValueTransfer
                                    | RuntimeCall::CowSnapshot
                            ) =>
                    {
                        let name = match call {
                            RuntimeCall::ResourceAcquire => "resource_acquire",
                            RuntimeCall::ResourceRelease => "resource_release",
                            RuntimeCall::ResourceTransfer => "resource_transfer",
                            RuntimeCall::ResourceFinalize => "resource_finalize",
                            RuntimeCall::ValueCopy => "value_copy",
                            RuntimeCall::ValuePublish => "value_publish",
                            RuntimeCall::ValueDrop => "value_drop",
                            RuntimeCall::ValueForget => "value_forget",
                            RuntimeCall::ValueTransfer => "value_transfer",
                            RuntimeCall::CowSnapshot => "cow_snapshot",
                            _ => unreachable!(),
                        };
                        self.invoke("std/runtime/value.gg", name, args, memory)
                    }
                    Boundary::Call(CallTarget::Runtime(
                        RuntimeCall::ValueTransfer | RuntimeCall::CowSnapshot,
                    )) => {
                        memory.copy_within(
                            args[1] as usize..(args[1] + args[2]) as usize,
                            args[0] as usize,
                        );
                        vec![]
                    }
                    Boundary::Call(CallTarget::Runtime(RuntimeCall::ValueRepeat))
                        if self.metadata.is_some() =>
                    {
                        self.invoke("std/runtime/heap.gg", "value_repeat", args, memory)
                    }
                    Boundary::Call(CallTarget::Runtime(RuntimeCall::ValueRepeat)) => {
                        let stride = args[3] / args[2];
                        for index in 0..args[2] {
                            memory.copy_within(
                                args[1] as usize..(args[1] + stride) as usize,
                                (args[0] + index * stride) as usize,
                            );
                        }
                        vec![]
                    }
                    Boundary::Call(CallTarget::Runtime(
                        RuntimeCall::ValueCopy
                        | RuntimeCall::ValuePublish
                        | RuntimeCall::ValueDrop
                        | RuntimeCall::ValueForget,
                    )) => vec![],
                    Boundary::Storage(Op::SymbolAddr(Symbol::TypeRecords)) => {
                        vec![self.type_pools[0]]
                    }
                    Boundary::Storage(Op::SymbolAddr(symbol @ Symbol::Vtable { .. })) => {
                        let name = crate::backend::x64::mangle::mangle_symbol(symbol);
                        if let Some(at) = self.vtables[name.as_str()].1 {
                            return vec![at];
                        }
                        let bytes = self.vtables[name.as_str()].0.len();
                        let at = self.allocate(memory, bytes);
                        memory[at as usize..at as usize + bytes]
                            .copy_from_slice(self.vtables[name.as_str()].0);
                        let relocations = self.vtable_relocations;
                        for relocation in relocations
                            .iter()
                            .filter(|relocation| relocation.blob == name)
                        {
                            let entry = *self
                                .bodies
                                .keys()
                                .find(|entry| {
                                    crate::backend::x64::mangle::mangle_instance(entry)
                                        == relocation.symbol
                                })
                                .expect("vtable relocation 必须指向实际 LIR shim");
                            let code = self.function(entry);
                            put(memory, at + relocation.offset, code);
                        }
                        self.vtables.get_mut(name.as_str()).unwrap().1 = Some(at);
                        vec![at]
                    }
                    Boundary::Storage(Op::SymbolAddr(Symbol::TypeNames)) => {
                        vec![self.type_pools[1]]
                    }
                    Boundary::Storage(Op::SymbolAddr(Symbol::TypeDescriptor(key))) => {
                        if self.metadata.is_some() {
                            let base = self.types(memory);
                            let index = self
                                .metadata
                                .as_ref()
                                .unwrap()
                                .world
                                .types
                                .iter()
                                .position(|entry| entry.type_key == *key)
                                .expect("类型已冻结");
                            vec![
                                base + crate::runtime::gc_metadata_section::descriptor_offset(
                                    u32::try_from(index).unwrap(),
                                ),
                            ]
                        } else {
                            vec![self.sizes[key]]
                        }
                    }
                    Boundary::Storage(Op::GcAlloc {
                        descriptor,
                        placement,
                        ..
                    }) => {
                        let at = self.allocate(memory, usize::try_from(args[0]).unwrap());
                        if self.root_frames.is_some() {
                            self.gc_objects.insert(at, args[0] as usize);
                            self.gc_descriptors.insert(at, *descriptor);
                        }
                        if *placement == crate::frontend::gir::placement::PlacementKind::Resource {
                            self.resources.push((at, *descriptor));
                        }
                        vec![at]
                    }
                    Boundary::Storage(Op::RegionAlloc { .. }) => {
                        vec![self.allocate(memory, usize::try_from(args[0]).unwrap())]
                    }
                    Boundary::Storage(Op::GcWriteBarrier { .. }) => vec![],
                    Boundary::Storage(Op::SymbolAddr(Symbol::Data(index))) => {
                        let key = (body.instance, *index);
                        if let Some(&at) = self.static_data.get(&key) {
                            return vec![at];
                        }
                        let data = &body.data[*index as usize].bytes;
                        let at = self.allocate(memory, data.len()) as usize;
                        memory[at..at + data.len()].copy_from_slice(data);
                        self.static_data.insert(key, at as u64);
                        vec![at as u64]
                    }
                    Boundary::Machine(op) => {
                        self.machine_hook.expect("固定机器边界脚本")(self, op, args, memory)
                    }
                    other => panic!("地址函数不应跨越未登记边界 {other:?}"),
                }
            },
            block_budget,
            frames,
        )
    }
    pub(super) fn text(
        &mut self,
        body: &Body,
        text: &str,
        extra: &[u64],
        memory: &mut Vec<u8>,
    ) -> Vec<u64> {
        self.heap = 4096;
        self.static_data.clear();
        memory[128..128 + text.len()].copy_from_slice(text.as_bytes());
        memory[64..72].copy_from_slice(&128u64.to_le_bytes());
        memory[72..80].copy_from_slice(&(text.len() as u64).to_le_bytes());
        let mut args = if body.signature.sret.is_some() {
            vec![32, 64]
        } else {
            vec![64]
        };
        args.extend_from_slice(extra);
        let result = self.run(body, &args, memory);
        if let Some((bytes, _, _)) = body.signature.sret {
            assert!(result.is_empty());
            (0..bytes)
                .step_by(8)
                .map(|offset| {
                    u64::from_le_bytes(
                        memory[32 + offset as usize..40 + offset as usize]
                            .try_into()
                            .unwrap(),
                    )
                })
                .collect()
        } else {
            result
        }
    }
}
