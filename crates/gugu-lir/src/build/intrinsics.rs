use super::values::Computed;
use super::{Builder, Diagnostic, Storage, TypeKind, invalid};
use crate::body::{
    Condition, Conversion, IntOp, Op, Origin, Provenance, RuntimeCall, Symbol, Type, ValueId,
    ValueType, id,
};
use crate::gir::placement::PlacementKind;
use crate::runtime::{
    COROUTINE_PACK_ALIGN, COROUTINE_PACK_BYTES, COROUTINE_PACK_FLOAT_LANES,
    COROUTINE_PACK_INTEGER_LANES, COROUTINE_PACK_TRACE_NONE, COROUTINE_RESULT_FLOAT,
    COROUTINE_RESULT_SECOND_SHIFT, COROUTINE_RESULT_SRET, coroutine_pack_float_offset,
    coroutine_pack_integer_offset, coroutine_pack_trace_code, coroutine_pack_trace_shift,
};
use crate::{gir::body as g, hir};

impl Builder<'_> {
    pub(super) fn intrinsic(
        &mut self,
        op: &g::IntrinsicOp,
        operands: &[g::Operand],
        types: &[hir::TypeId],
        ty: u32,
    ) -> Result<Computed, Diagnostic> {
        match op {
            g::IntrinsicOp::PanicTake => {
                let bits =
                    self.runtime(RuntimeCall::PanicTake, &[], &[ValueType::scalar(Type::I64)])?[0];
                let raw = self.int_to_raw(bits);
                let value = self.emit_one(
                    Op::Convert(Conversion::RawToReference),
                    &[raw],
                    ValueType::pointer(Provenance::GcHeap),
                    Origin::Derived(raw),
                );
                Ok(Computed::Values {
                    ty,
                    values: vec![value],
                })
            }
            g::IntrinsicOp::PackFor => {
                Err(invalid("pack loop reached LIR before monomorphization"))
            }
            g::IntrinsicOp::StringBytes | g::IntrinsicOp::StringFromUtf8Unchecked => {
                let input = self.operand(&operands[0])?;
                let values = match input {
                    Computed::Values { values, .. } => values,
                    Computed::Address { address, .. } => {
                        let pointer =
                            self.load(address, ValueType::pointer(Provenance::GcHeap), 8, false);
                        let length_address = self.offset(address, 8);
                        let length =
                            self.load(length_address, ValueType::scalar(Type::I64), 8, false);
                        vec![pointer, length]
                    }
                };
                if matches!(op, g::IntrinsicOp::StringBytes) {
                    Ok(Computed::Values { ty, values })
                } else {
                    let address = self.temporary(ty)?;
                    self.store(address, values[0], 8, false);
                    let length_address = self.offset(address, 8);
                    self.store(length_address, values[1], 8, false);
                    Ok(Computed::Address { ty, address })
                }
            }
            g::IntrinsicOp::SizeOf | g::IntrinsicOp::AlignOf | g::IntrinsicOp::OffsetOf { .. } => {
                let input = types
                    .first()
                    .ok_or_else(|| invalid("布局 intrinsic 缺少具体类型"))?
                    .0;
                let layout = self
                    .layout(input)
                    .layout
                    .ok_or_else(|| invalid("布局 intrinsic 的类型尚未具体化"))?;
                let number = match op {
                    g::IntrinsicOp::SizeOf => layout.size,
                    g::IntrinsicOp::AlignOf => layout.align,
                    g::IntrinsicOp::OffsetOf { field } => {
                        self.fields(input, 0, 0)?
                            .get(usize::try_from(*field).expect("字段编号"))
                            .ok_or_else(|| invalid("offset_of 字段越界"))?
                            .0
                    }
                    _ => unreachable!(),
                };
                Ok(Computed::Values {
                    ty,
                    values: vec![self.constant(number, Type::I64)],
                })
            }
            g::IntrinsicOp::TypeId => {
                if let Some(input) = types.first() {
                    let key = self.layout(input.0).key;
                    let value = self.type_id_value(&key)?;
                    Ok(Computed::Values {
                        ty,
                        values: vec![value],
                    })
                } else {
                    let value = self.operand(
                        operands
                            .first()
                            .ok_or_else(|| invalid("TypeId 转整数缺少输入"))?,
                    )?;
                    let values = self.computed_values(value)?;
                    let target = self
                        .scalar_lanes(ty)
                        .ok_or_else(|| invalid("TypeId 结果没有标量类型"))?[0]
                        .1
                        .ty;
                    Ok(Computed::Values {
                        ty,
                        values: vec![self.integer_resize(values[0], target, false)],
                    })
                }
            }
            g::IntrinsicOp::TypeName => {
                if let Some(input) = types.first() {
                    let record = self.mono.universe.record(&self.layout(input.0).key)?;
                    self.literal(&g::ConstValue::String(record.name.clone()), ty)
                } else {
                    // 运行时 `TypeId.name()`：按稠密编号查 type section 的 name pool。
                    let id = self.operand(
                        operands
                            .first()
                            .ok_or_else(|| invalid("TypeId 名称缺少输入"))?,
                    )?;
                    let id = self.computed_values(id)?[0];
                    let id = self.integer_resize(id, Type::I64, false);
                    let records = self.emit_one(
                        Op::SymbolAddr(Symbol::TypeRecords),
                        &[],
                        ValueType::pointer(Provenance::Metadata),
                        Origin::Symbol,
                    );
                    let stride = self.constant(80, Type::I64);
                    let offset = self.emit_one(
                        Op::Integer(IntOp::Mul),
                        &[id, stride],
                        ValueType::scalar(Type::I64),
                        Origin::None,
                    );
                    let record = self.dynamic_offset(records, offset);
                    let name_offset = self.offset(record, 16);
                    let name_offset =
                        self.load(name_offset, ValueType::scalar(Type::I32), 4, false);
                    let name_offset = self.integer_resize(name_offset, Type::I64, false);
                    let name_len = self.offset(record, 20);
                    let name_len = self.load(name_len, ValueType::scalar(Type::I32), 4, false);
                    let name_len = self.integer_resize(name_len, Type::I64, false);
                    let names = self.emit_one(
                        Op::SymbolAddr(Symbol::TypeNames),
                        &[],
                        ValueType::pointer(Provenance::GcHeap),
                        Origin::Symbol,
                    );
                    let pointer = self.dynamic_offset(names, name_offset);
                    let address = self.temporary(ty)?;
                    self.store(address, pointer, 8, false);
                    let end = self.offset(address, 8);
                    self.store(end, name_len, 8, false);
                    Ok(Computed::Address { ty, address })
                }
            }
            g::IntrinsicOp::StaticRef(definition) => {
                // 局部类型已被具体化改写为地址类型；块尺寸必须取声明的值类型（`types[0]`），
                // 否则每个静态都会得到「一个指针宽」的块。
                let declared = *types
                    .first()
                    .ok_or_else(|| invalid("静态引用缺少声明的值类型"))?;
                let block = self.static_block(*definition, declared.0)?;
                let address = self.static_value(*definition, block);
                let raw = self.raw_pointer(address);
                let address = self.emit_one(
                    Op::Convert(crate::body::Conversion::RawToReference),
                    &[raw],
                    ValueType::pointer(Provenance::GcInterior),
                    Origin::Derived(raw),
                );
                Ok(Computed::Values {
                    ty,
                    values: vec![address],
                })
            }
            g::IntrinsicOp::StaticInitialized(definition) => {
                let declared = *types
                    .first()
                    .ok_or_else(|| invalid("静态初始化位读取缺少声明的值类型"))?;
                let block = self.static_block(*definition, declared.0)?;
                // 位字是块首的 8 字节；读点守卫据此决定是否先跑初始化器。
                Ok(Computed::Values {
                    ty,
                    values: vec![self.load(block, ValueType::scalar(Type::I64), 8, false)],
                })
            }
            g::IntrinsicOp::PtrRead | g::IntrinsicOp::ReadUnaligned => {
                let pointer = self.operand(&operands[0])?;
                let pointer = self.computed_values(pointer)?[0];
                if let Some(lanes) = self.scalar_lanes(ty) {
                    let values = lanes
                        .into_iter()
                        .map(|(offset, kind)| {
                            let pointer = self.offset(pointer, offset);
                            let align = if matches!(op, g::IntrinsicOp::ReadUnaligned) {
                                1
                            } else {
                                u32::try_from(kind.ty.bytes().expect("读宽度")).expect("读对齐")
                            };
                            self.load(pointer, kind, align, false)
                        })
                        .collect();
                    Ok(Computed::Values { ty, values })
                } else {
                    Ok(Computed::Address {
                        ty,
                        address: pointer,
                    })
                }
            }
            g::IntrinsicOp::PtrWrite | g::IntrinsicOp::WriteUnaligned => {
                let pointer = self.operand(&operands[0])?;
                let pointer = self.computed_values(pointer)?[0];
                let value = self.operand(&operands[1])?;
                if matches!(op, g::IntrinsicOp::WriteUnaligned) {
                    let values = self.computed_values(value)?;
                    for (index, value) in values.into_iter().enumerate() {
                        let pointer =
                            self.offset(pointer, u64::try_from(index).expect("piece 编号") * 8);
                        self.store(pointer, value, 1, false);
                    }
                } else {
                    self.store_computed(pointer, value.ty(), value)?;
                }
                Ok(Computed::Values {
                    ty,
                    values: Vec::new(),
                })
            }
            g::IntrinsicOp::UninitAsPtr | g::IntrinsicOp::UninitWrite => {
                let value = self.operand(&operands[0])?;
                let pointer = self.computed_address(value)?;
                if matches!(op, g::IntrinsicOp::UninitWrite) {
                    let value = self.operand(&operands[1])?;
                    self.store_computed(pointer, value.ty(), value)?;
                    return Ok(Computed::Values {
                        ty,
                        values: Vec::new(),
                    });
                }
                let target = self
                    .scalar_lanes(ty)
                    .ok_or_else(|| invalid("MaybeUninit 指针结果缺少机器类型"))?;
                let pointer = if target[0].1.provenance == Some(Provenance::Raw) {
                    self.emit_one(
                        Op::Convert(Conversion::PointerCast),
                        &[pointer],
                        target[0].1,
                        Origin::Derived(pointer),
                    )
                } else {
                    pointer
                };
                Ok(Computed::Values {
                    ty,
                    values: vec![pointer],
                })
            }
            g::IntrinsicOp::ArenaNew { sync } => {
                let capacity = self.operand(&operands[0])?;
                let capacity = self.computed_values(capacity)?[0];
                let capacity = self.integer_resize(capacity, Type::I64, true);
                let shared = self.constant(u64::from(*sync), Type::I64);
                // glue 约定返回 `uint`（data 段尾 control-16），这里落成句柄
                // `_region` 字段要求的 GcInterior 引用车道。
                let word = self.runtime(
                    RuntimeCall::ArenaNew,
                    &[capacity, shared],
                    &[ValueType::scalar(Type::I64)],
                )?[0];
                let pointer = self.arena_word_to_ref(word)?;
                Ok(Computed::Values {
                    ty,
                    values: vec![pointer],
                })
            }
            g::IntrinsicOp::ArenaAlloc { sync } => {
                let element = types
                    .first()
                    .ok_or_else(|| invalid("arena alloc 缺少元素类型"))?
                    .0;
                let (key, layout) = {
                    let info = self.layout(element);
                    if info.passing.has_resource() {
                        return Err(invalid("arena 不接受含 resource 字段的类型"));
                    }
                    (
                        info.key,
                        info.layout
                            .ok_or_else(|| invalid("arena alloc 的元素类型缺少布局"))?,
                    )
                };
                let receiver = self.operand(&operands[0])?;
                let address = self.computed_address(receiver)?;
                let region = self.load(
                    address,
                    ValueType::pointer(Provenance::GcInterior),
                    8,
                    false,
                );
                let region = self.pointer_bits(region);
                let kind = self.type_id_value(&key)?;
                let kind = self.integer_resize(kind, Type::I64, false);
                let bytes = self.constant(layout.size, Type::I64);
                let granular = self.constant(layout.align, Type::I64);
                let call = if *sync {
                    RuntimeCall::ArenaAllocSync
                } else {
                    RuntimeCall::ArenaAlloc
                };
                let word = self.runtime(
                    call,
                    &[region, kind, bytes, granular],
                    &[ValueType::scalar(Type::I64)],
                )?[0];
                let pointer = self.arena_word_to_ref(word)?;
                let value = self.operand(&operands[1])?;
                self.store_computed(pointer, element, value)?;
                Ok(Computed::Values {
                    ty,
                    values: vec![pointer],
                })
            }
            g::IntrinsicOp::Subslice { .. } => self.subslice(operands, ty),
            g::IntrinsicOp::Is | g::IntrinsicOp::Downcast | g::IntrinsicOp::DowncastCopy => {
                self.any_reflection(op, &operands[0], types[0].0, ty)
            }
            g::IntrinsicOp::ChanNew | g::IntrinsicOp::ChanClose => {
                self.channel_ctor(op, operands, ty)
            }
            g::IntrinsicOp::ChanTrySend | g::IntrinsicOp::ChanTryRecv => {
                self.channel_try(op, operands, ty)
            }
            g::IntrinsicOp::Spawn(g::SpawnTarget::Body(definition)) => {
                self.closure(*definition, ty, true, None)
            }
            g::IntrinsicOp::Spawn(g::SpawnTarget::Function(site)) => {
                let (function, arguments) = operands
                    .split_first()
                    .ok_or_else(|| invalid("异步函数调用缺少目标"))?;
                self.spawn_callee(&g::Callee::Value(function.clone()), *site, arguments, ty)
            }
            g::IntrinsicOp::Spawn(g::SpawnTarget::Method { dispatch, site }) => {
                let method = self
                    .owner
                    .dispatches
                    .get(*dispatch as usize)
                    .ok_or_else(|| invalid("异步方法的派发编号越界"))?;
                let callee = if method.dynamic {
                    g::Callee::Dynamic(*dispatch)
                } else {
                    g::Callee::Dispatch(*dispatch)
                };
                self.spawn_callee(&callee, *site, operands, ty)
            }
            g::IntrinsicOp::Asm(index) => self.inline_asm(*index, operands, ty),
            g::IntrinsicOp::DeferChainEmpty => {
                let value = self.emit_one(
                    Op::IConst(0),
                    &[],
                    ValueType::pointer(Provenance::GcHeap),
                    Origin::None,
                );
                Ok(Computed::Values {
                    ty,
                    values: vec![value],
                })
            }
            g::IntrinsicOp::DeferChainPush { action }
            | g::IntrinsicOp::DeferChainEnv { action } => {
                let target = if matches!(op, g::IntrinsicOp::DeferChainPush { .. }) {
                    RuntimeCall::DeferPush
                } else {
                    RuntimeCall::DeferEnvironment
                };
                let mut args = vec![self.constant(u64::from(*action), Type::I32)];
                for operand in operands {
                    let value = self.operand(operand)?;
                    args.extend(self.computed_values(value)?);
                }
                self.runtime_result(target, args, ty)
            }
            g::IntrinsicOp::DeferChainAction | g::IntrinsicOp::DeferChainPop => {
                let target = if matches!(op, g::IntrinsicOp::DeferChainAction) {
                    RuntimeCall::DeferAction
                } else {
                    RuntimeCall::DeferPop
                };
                let mut args = Vec::new();
                for operand in operands {
                    let value = self.operand(operand)?;
                    args.extend(self.computed_values(value)?);
                }
                self.runtime_result(target, args, ty)
            }
        }
    }

    /// 静态块地址：块尺寸取声明的值类型（具体编号）。
    ///
    /// `StaticRef`、`StaticInitialized` 与初始化器发布共用同一存储定位；协程槽编号
    /// 由初始化表顺序确定且连续，运行时按编号直接访问当前协程的槽表。
    pub(super) fn static_block(
        &mut self,
        definition: hir::DefId,
        value_ty: u32,
    ) -> Result<ValueId, Diagnostic> {
        let declaration = &self.module.definitions[definition.index()];
        let layout = self
            .layout(value_ty)
            .layout
            .ok_or_else(|| invalid("static 缺少具体布局"))?;
        let locals = self
            .module
            .initialization
            .iter()
            .filter(|init| init.domain == hir::StorageDomain::Coroutine);
        if let Some(index) = locals
            .clone()
            .position(|init| init.definition == definition)
        {
            let count = locals.count();
            let key = self.layout(value_ty).key;
            debug_assert!(index < count, "协程局部槽编号必须属于连续初始化表");
            let index = self.constant(index as u64, Type::I64);
            let count = self.constant(count as u64, Type::I64);
            let kind = self.type_id_value(&key)?;
            let kind = self.integer_resize(kind, Type::I64, false);
            let bytes = self.constant(layout.size.max(1), Type::I64);
            let align = self.constant(layout.align, Type::I64);
            let address = self.runtime(
                RuntimeCall::CoroutineLocal,
                &[index, count, kind, bytes, align],
                &[ValueType::scalar(Type::I64)],
            )?[0];
            let raw = self.int_to_raw(address);
            // glue 返回控制区的稳定表项；值槽自身由受管指针单独保存。
            return Ok(self.emit_one(
                Op::Convert(Conversion::RawToReference),
                &[raw],
                ValueType::pointer(Provenance::Foreign),
                Origin::Derived(raw),
            ));
        }
        let thread_local = self.module.initialization.iter().any(|init| {
            init.definition == definition && init.domain == hir::StorageDomain::OsThread
        });
        let symbol = Symbol::Global {
            key: declaration.key,
            thread_local,
            bytes: layout.size,
        };
        Ok(self.emit_one(
            Op::SymbolAddr(symbol),
            &[],
            ValueType::pointer(Provenance::Foreign),
            Origin::Symbol,
        ))
    }

    pub(super) fn static_value(&mut self, definition: hir::DefId, block: ValueId) -> ValueId {
        let slot = self.offset(block, 8);
        if self.module.initialization.iter().any(|init| {
            init.definition == definition && init.domain == hir::StorageDomain::Coroutine
        }) {
            self.load(slot, ValueType::pointer(Provenance::GcHeap), 8, false)
        } else {
            slot
        }
    }

    /// glue 返回的 `uint` 槽位地址落成受管引用：I64 → 裸指针 → GcInterior，
    /// 与 `(&T)(p)` 的 RawToReference 是同一条转换通道。
    fn arena_word_to_ref(&mut self, word: ValueId) -> Result<ValueId, Diagnostic> {
        let raw = self.int_to_raw(word);
        Ok(self.emit_one(
            Op::Convert(crate::body::Conversion::RawToReference),
            &[raw],
            ValueType::pointer(Provenance::GcInterior),
            Origin::Derived(raw),
        ))
    }

    pub(super) fn runtime_result(
        &mut self,
        call: RuntimeCall,
        mut args: Vec<ValueId>,
        ty: u32,
    ) -> Result<Computed, Diagnostic> {
        if self.indirect_abi(ty) {
            let address = self.temporary(ty)?;
            args.insert(0, address);
            self.runtime(call, &args, &[])?;
            Ok(Computed::Address { ty, address })
        } else {
            let mut kinds: Vec<_> = self
                .abi_lanes(ty)
                .into_iter()
                .map(|(_, _, kind)| kind)
                .collect();
            if matches!(call, RuntimeCall::DeferPush | RuntimeCall::DeferPop) {
                kinds = vec![ValueType::pointer(Provenance::GcHeap)];
            }
            let values = self.runtime(call, &args, &kinds)?;
            Ok(Computed::Values { ty, values })
        }
    }

    pub(super) fn length(&mut self, value: Computed) -> Result<ValueId, Diagnostic> {
        let ty = value.ty();
        if let Some(length) = self.static_length(ty) {
            return Ok(self.constant(length, Type::I64));
        }
        match value {
            Computed::Values { values, .. } if values.len() == 2 => Ok(values[1]),
            Computed::Address { address, .. } => {
                let length = self.offset(address, 8);
                Ok(self.load(length, ValueType::scalar(Type::I64), 8, false))
            }
            _ => Err(invalid("len 输入没有固定长度或 fat pointer")),
        }
    }

    fn subslice(&mut self, operands: &[g::Operand], ty: u32) -> Result<Computed, Diagnostic> {
        let base = self.operand(&operands[0])?;
        let source_ty = base.ty();
        let pointer = match base {
            Computed::Values { values, .. } => values[0],
            Computed::Address { address, .. }
                if matches!(self.kind(source_ty), TypeKind::Array { .. }) =>
            {
                address
            }
            Computed::Address { address, .. } => self.load(
                address,
                ValueType::pointer(Provenance::GcInterior),
                8,
                false,
            ),
        };
        let start = self.operand(&operands[1])?;
        let start = self.computed_values(start)?[0];
        let end = self.operand(&operands[2])?;
        let end = self.computed_values(end)?[0];
        let start = self.integer_resize(start, Type::I64, false);
        let end = self.integer_resize(end, Type::I64, false);
        let element_size = self.slice_element_size(source_ty)?;
        let size = self.constant(element_size, Type::I64);
        let offset = self.emit_one(
            Op::Integer(IntOp::Mul),
            &[start, size],
            ValueType::scalar(Type::I64),
            Origin::None,
        );
        let pointer = self.dynamic_offset(pointer, offset);
        let length = self.emit_one(
            Op::Integer(IntOp::Sub),
            &[end, start],
            ValueType::scalar(Type::I64),
            Origin::None,
        );
        Ok(Computed::Values {
            ty,
            values: vec![pointer, length],
        })
    }

    fn slice_element_size(&self, ty: u32) -> Result<u64, Diagnostic> {
        match self.kind(ty) {
            TypeKind::String => Ok(1),
            TypeKind::Array { element, .. } | TypeKind::Slice(element) => Ok(self
                .layout(*element)
                .layout
                .ok_or_else(|| invalid("切片元素缺少布局"))?
                .size),
            TypeKind::Reference(inner) => self.slice_element_size(*inner),
            _ => Err(invalid("子切片输入不是序列")),
        }
    }

    pub(super) fn utf8_check(&mut self, operands: &[g::Operand]) -> Result<ValueId, Diagnostic> {
        let base = self.operand(&operands[0])?;
        // 与 `concat` 同理：切片/字符串是 COW 聚合，glue 绑定需要显式 (data, len) 车道。
        let mut args = self.explicit_abi_values(base)?;
        for endpoint in &operands[1..] {
            let endpoint = self.operand(endpoint)?;
            args.extend(self.computed_values(endpoint)?);
        }
        Ok(self.runtime(
            RuntimeCall::Utf8Boundary,
            &args,
            &[ValueType::scalar(Type::I8)],
        )?[0])
    }

    pub(super) fn allocate_array(
        &mut self,
        element: u32,
        length: &g::Operand,
        ty: u32,
    ) -> Result<Computed, Diagnostic> {
        let value = self.operand(length)?;
        let length = self.computed_values(value)?[0];
        let size = self
            .layout(element)
            .layout
            .ok_or_else(|| invalid("动态数组缺少元素布局"))?
            .size;
        let size = self.constant(size, Type::I64);
        let bytes = self.emit_one(
            Op::Integer(IntOp::Mul),
            &[length, size],
            ValueType::scalar(Type::I64),
            Origin::None,
        );
        // 零长度动态数组仍必须分配一个非空对象：收集器以 header 里的字节数区分
        // 「有效对象」与陈旧指针，0 字节对象会被当成坏指针；对象尺寸钳到 8 字节，
        // 逻辑长度仍保留 0。
        let zero = self.constant(0, Type::I64);
        let empty = self.compare_value(Condition::Eq, false, bytes, zero);
        let minimum = self.constant(8, Type::I64);
        let bytes = self.emit_one(
            Op::Select,
            &[empty, minimum, bytes],
            ValueType::scalar(Type::I64),
            Origin::None,
        );
        let descriptor = self.layout(element).key;
        let align = u32::try_from(self.layout(element).layout.expect("元素布局").align)
            .map_err(|_| invalid("数组对齐越界"))?;
        let allocation = self.next_allocation;
        self.next_allocation += 1;
        let placement = if self.layout(element).passing.has_resource() {
            PlacementKind::Resource
        } else {
            PlacementKind::LocalHeap
        };
        let pointer = self.emit_one(
            Op::GcAlloc {
                descriptor,
                align,
                placement,
                compressed: false,
            },
            &[bytes],
            ValueType::pointer(Provenance::GcHeap),
            Origin::Allocation(allocation),
        );
        Ok(Computed::Values {
            ty,
            values: vec![pointer, length],
        })
    }

    pub(super) fn closure(
        &mut self,
        definition: hir::DefId,
        ty: u32,
        spawn: bool,
        captures: Option<&[g::Operand]>,
    ) -> Result<Computed, Diagnostic> {
        let environment = self.capture_environment(definition, captures, spawn)?;
        if !spawn {
            return Ok(Computed::Values {
                ty,
                values: if self.layout(ty).layout.expect("闭包布局").size == 0 {
                    Vec::new()
                } else {
                    vec![environment]
                },
            });
        }
        let instance = self
            .instance
            .functions
            .iter()
            .find(|callee| callee.definition == definition.0)
            .ok_or_else(|| invalid("协程缺少闭合实例"))?;
        let code = self.emit_one(
            Op::SymbolAddr(Symbol::Instance(instance.instance)),
            &[],
            ValueType::pointer(Provenance::Code),
            Origin::Symbol,
        );
        let owner = self
            .module
            .owners
            .iter()
            .find(|owner| owner.definition == definition)
            .ok_or_else(|| invalid("协程没有冻结 owner"))?;
        let mut lanes = Vec::new();
        if !owner.captures.is_empty() {
            lanes.push(environment);
        }
        let result_kind = self.spawn_result_kind(ty)?;
        self.spawn_call(code, &lanes, ty, result_kind)
    }

    fn channel_ctor(
        &mut self,
        op: &g::IntrinsicOp,
        operands: &[g::Operand],
        ty: u32,
    ) -> Result<Computed, Diagnostic> {
        if matches!(op, g::IntrinsicOp::ChanClose) {
            let handle =
                self.operand(operands.first().ok_or_else(|| invalid("close 缺少通道"))?)?;
            let handle = self.uint_bits(handle)?;
            let values = self.runtime(
                RuntimeCall::ChannelClose,
                &[handle],
                &[ValueType::scalar(Type::I8)],
            )?;
            return Ok(Computed::Values { ty, values });
        }
        let element = match self.kind(ty) {
            TypeKind::Channel(element) => *element,
            _ => return Err(invalid("channel 构造的结果不是 chan")),
        };
        let capacity = self.operand(operands.first().ok_or_else(|| invalid("chan 缺少容量"))?)?;
        let capacity = self.uint_bits(capacity)?;
        let desc = self.descriptor(element);
        let desc = self.raw_pointer(desc);
        let handle = self.runtime(
            RuntimeCall::ChannelNew,
            &[capacity, desc],
            &[ValueType::scalar(Type::I64)],
        )?;
        Ok(Computed::Values { ty, values: handle })
    }

    fn channel_try(
        &mut self,
        op: &g::IntrinsicOp,
        operands: &[g::Operand],
        ty: u32,
    ) -> Result<Computed, Diagnostic> {
        let send = matches!(op, g::IntrinsicOp::ChanTrySend);
        let target = if send {
            RuntimeCall::ChannelTrySend
        } else {
            RuntimeCall::ChannelTryRecv
        };
        let handle = operands.first().ok_or_else(|| invalid("try 缺少通道"))?;
        let payload_ty = if send { None } else { self.ok_payload(ty)? };
        let payload = match payload_ty {
            Some(inner)
                if self
                    .layout(inner)
                    .layout
                    .is_some_and(|layout| layout.size != 0) =>
            {
                Some(self.temporary(inner)?)
            }
            _ => None,
        };
        let status = if send {
            self.channel_transfer(target, handle, operands.get(1), None)?
        } else {
            let handle_value = self.operand(handle)?;
            let handle_bits = self.uint_bits(handle_value)?;
            let pointer = if let Some(address) = payload {
                self.raw_pointer(address)
            } else {
                let zero = self.constant(0, Type::I64);
                self.int_to_raw(zero)
            };
            let desc = if let Some(inner) = payload_ty {
                let desc = self.descriptor(inner);
                self.raw_pointer(desc)
            } else {
                let zero = self.constant(0, Type::I64);
                self.int_to_raw(zero)
            };
            self.runtime(
                target,
                &[handle_bits, pointer, desc],
                &[ValueType::scalar(Type::I8)],
            )?[0]
        };
        let address = self.finish_try(ty, payload_ty, payload, status)?;
        Ok(Computed::Address { ty, address })
    }

    /// `try_*` 的三态：1 成功，0 Full/Empty，2 Closed。
    fn finish_try(
        &mut self,
        ty: u32,
        payload_ty: Option<u32>,
        payload: Option<ValueId>,
        status: ValueId,
    ) -> Result<ValueId, Diagnostic> {
        let address = self.temporary(ty)?;
        self.zero_object(address, ty)?;
        let success = self.constant(1, Type::I8);
        let ok = self.compare_value(crate::body::Condition::Eq, false, status, success);
        let received = self.fresh(self.source.clone(), false);
        let failed = self.fresh(self.source.clone(), false);
        let done = self.fresh(self.source.clone(), false);
        self.branch(ok, received, failed);
        self.current = received;
        // Result 变体复用载荷存储；只写当前变体，失败时不读取未交付的临时槽。
        if let (Some(payload), Some(payload_ty)) = (payload, payload_ty) {
            let (offset, _) = self.fields(ty, 0, 1)?[0];
            let destination = self.offset(address, offset);
            self.copy_memory(destination, payload, payload_ty)?;
        }
        self.jump(done);
        self.current = failed;
        let err_tag = self.constant(1, Type::I8);
        self.store(address, err_tag, 1, false);
        let (err_at, _) = self.fields(ty, 1, 1)?[0];
        let closed_code = self.constant(2, Type::I8);
        let closed = self.compare_value(crate::body::Condition::Eq, false, status, closed_code);
        let closed_tag = self.constant(1, Type::I8);
        let empty_tag = self.constant(0, Type::I8);
        let inner = self.emit_one(
            Op::Select,
            &[closed, closed_tag, empty_tag],
            ValueType::scalar(Type::I8),
            Origin::None,
        );
        let err_slot = self.offset(address, err_at);
        self.store(err_slot, inner, 1, false);
        self.jump(done);
        self.current = done;
        Ok(address)
    }

    fn spawn_callee(
        &mut self,
        callee: &g::Callee,
        site: crate::mono::instantiate::CallSite,
        operands: &[g::Operand],
        ty: u32,
    ) -> Result<Computed, Diagnostic> {
        // 同一定义可同时有多个闭合实例；复用普通调用的位点绑定与隐藏环境参数。
        let mut lanes = Vec::new();
        let mut arguments = operands.iter();
        let code = match self.callee(callee, site, &mut lanes)? {
            crate::body::CallTarget::Instance(instance) => self.emit_one(
                Op::SymbolAddr(Symbol::Instance(instance)),
                &[],
                ValueType::pointer(Provenance::Code),
                Origin::Symbol,
            ),
            crate::body::CallTarget::Indirect => {
                // 函数句柄的第一字为适配入口，第二字（包括空环境）仍是它的首个实参。
                let [code, environment] = lanes.as_slice() else {
                    return Err(invalid("异步函数句柄缺少代码或环境"));
                };
                if self.machine_type(*code) != ValueType::pointer(Provenance::Code)
                    || self.machine_type(*environment) != ValueType::pointer(Provenance::GcHeap)
                {
                    return Err(invalid("异步函数句柄车道与适配入口不匹配"));
                }
                lanes.remove(0)
            }
            crate::body::CallTarget::Vtable { slot } => {
                let receiver = arguments
                    .next()
                    .ok_or_else(|| invalid("异步动态派发缺少接收者"))?;
                self.spawn_dispatch(receiver, slot, &mut lanes)?
            }
            _ => return Err(invalid("异步调用需要受管函数入口")),
        };
        for operand in arguments {
            let value = self.spawn_argument(operand)?;
            lanes.extend(self.computed_values(value)?);
        }
        // 根种类与 sret 标志随入口 ABI 一同交给调度器。
        let result_kind = self.spawn_result_kind(ty)?;
        self.spawn_call(code, &lanes, ty, result_kind)
    }

    /// 与普通动态调用进入同一 shim。入口与载荷必须来自同一份胖对，
    /// 不能在任务运行时从已被重新绑定的 dyn 局部再次取得载荷。
    fn spawn_dispatch(
        &mut self,
        receiver: &g::Operand,
        slot: u32,
        lanes: &mut Vec<ValueId>,
    ) -> Result<ValueId, Diagnostic> {
        let value = self.spawn_argument(receiver)?;
        let ty = value.ty();
        let values = self.computed_values(value)?;
        let table = match (self.kind(ty), values.as_slice()) {
            (TypeKind::Dynamic, &[data, table]) => {
                lanes.extend([data, table]);
                table
            }
            (TypeKind::Reference(inner), &[pair])
                if matches!(self.kind(*inner), TypeKind::Dynamic) =>
            {
                let inner = *inner;
                let saved = self.spawn_payload(inner)?;
                self.copy_memory(saved, pair, inner)?;
                lanes.push(saved);
                let address = self.offset(saved, 8);
                self.load(address, ValueType::pointer(Provenance::Metadata), 8, false)
            }
            _ => return Err(invalid("异步动态派发的接收者不是 dyn 或 &dyn")),
        };
        let address = self.offset(table, 8 + u64::from(slot) * 8);
        Ok(self.load(address, ValueType::pointer(Provenance::Code), 8, false))
    }

    /// 间接参数和 sret 都可能跨过创建者的栈帧，必须由包持有带类型描述符的对象。
    fn spawn_payload(&mut self, ty: u32) -> Result<ValueId, Diagnostic> {
        let bytes = self.layout(ty).layout.expect("协程载荷布局").size;
        let placement = if self.layout(ty).passing.has_resource() {
            PlacementKind::Resource
        } else {
            PlacementKind::LocalHeap
        };
        self.allocate(ty, bytes, placement, None)
    }

    fn spawn_argument(&mut self, operand: &g::Operand) -> Result<Computed, Diagnostic> {
        // GIR 已按实参求值顺序取得独立副本。直接从这个槽交接，不经普通调用的栈临时。
        let value = match operand {
            g::Operand::MoveInternal(place) => self.read_place(*place)?,
            _ => self.operand(operand)?,
        };
        let ty = value.ty();
        if !self.indirect_abi(ty) {
            return Ok(value);
        }
        let address = self.spawn_payload(ty)?;
        if self.layout(ty).passing.has_resource() {
            let source = self.computed_address(value)?;
            let descriptor = self.descriptor(ty);
            let moved = matches!(operand, g::Operand::MoveInternal(_));
            if !moved {
                self.runtime(RuntimeCall::ResourceAcquire, &[source, descriptor], &[])?;
            }
            self.runtime(
                RuntimeCall::ValueTransfer,
                &[address, source, descriptor],
                &[],
            )?;
            if moved {
                self.runtime(RuntimeCall::ValueForget, &[source, descriptor], &[])?;
            }
        } else {
            self.store_computed(address, ty, value)?;
        }
        Ok(Computed::Address { ty, address })
    }

    fn spawn_result_type(&self, ty: u32) -> Result<Option<u32>, Diagnostic> {
        match self.kind(ty) {
            TypeKind::Join(payload) => Ok(Some(*payload)),
            _ => self.ok_payload(ty),
        }
    }

    /// sret 结果字指向完整载荷对象；直接返回按 ABI 位置登记两字，不能跳过非根车道。
    fn spawn_result_kind(&self, ty: u32) -> Result<u64, Diagnostic> {
        let Some(payload) = self.spawn_result_type(ty)? else {
            return Ok(0);
        };
        if self.indirect_abi(payload) {
            return Ok(COROUTINE_RESULT_SRET | coroutine_pack_trace_code(0));
        }
        if matches!(self.kind(payload), TypeKind::Float(_)) {
            return Ok(COROUTINE_RESULT_FLOAT);
        }
        let mut result = 0;
        for (offset, _, lane) in self.abi_lanes(payload) {
            let shift = match offset {
                0 => 0,
                8 => COROUTINE_RESULT_SECOND_SHIFT,
                _ => return Err(invalid("协程直接结果车道超过两字")),
            };
            result |= self.lane_trace(&lane, 0) << shift;
        }
        Ok(result)
    }

    /// `spawn(code, env, trace, result_kind)`：把内部 ABI 车道放进 9 个整数槽和 8 个浮点槽。
    fn spawn_call(
        &mut self,
        code: ValueId,
        lanes: &[ValueId],
        ty: u32,
        result_kind: u64,
    ) -> Result<Computed, Diagnostic> {
        let blob = self.temporary_bytes(
            u64::try_from(COROUTINE_PACK_BYTES).expect("参数包字节数"),
            u64::try_from(COROUTINE_PACK_ALIGN).expect("参数包对齐"),
            [0; 32],
            Vec::new(),
        )?;
        let zero = self.constant(0, Type::I64);
        for index in 0..(COROUTINE_PACK_BYTES / 8) {
            let slot = self.offset(
                blob,
                u64::try_from(coroutine_pack_integer_offset(index)).expect("车道偏移"),
            );
            self.store(slot, zero, 8, false);
        }
        // sret 载荷跨父子协程存活，复用带类型描述符的分配路径和参数包根。
        let indirect = result_kind & COROUTINE_RESULT_SRET != 0;
        let mut trace = COROUTINE_PACK_TRACE_NONE;
        if indirect {
            let payload = self.spawn_result_type(ty)?.expect("sret 必有结果类型");
            let result = self.spawn_payload(payload)?;
            self.store(blob, result, 8, false);
            trace = self.lane_trace(&self.machine_type(result), 0);
        }
        let mut gpr = usize::from(indirect);
        let mut xmm = 0usize;
        for lane in lanes {
            let kind = self.machine_type(*lane);
            if matches!(kind.ty, Type::F32 | Type::F64) {
                if xmm >= COROUTINE_PACK_FLOAT_LANES {
                    return Err(invalid("spawn 浮点参数超过参数包浮点车道数"));
                }
                let slot = self.offset(
                    blob,
                    u64::try_from(coroutine_pack_float_offset(xmm)).expect("车道偏移"),
                );
                // 入口原样装入整个向量寄存器；f32 必须保留低 32 位，不能升为 f64。
                self.store(slot, *lane, 8, false);
                trace |= self.lane_trace(&kind, COROUTINE_PACK_INTEGER_LANES + xmm);
                xmm += 1;
            } else {
                if gpr >= COROUTINE_PACK_INTEGER_LANES {
                    return Err(invalid("spawn 整数参数超过参数包车道数"));
                }
                let bits = if kind.ty == Type::Ptr {
                    self.emit_one(
                        Op::Convert(Conversion::PointerToInt),
                        &[*lane],
                        ValueType::scalar(Type::I64),
                        Origin::None,
                    )
                } else {
                    *lane
                };
                let slot = self.offset(
                    blob,
                    u64::try_from(coroutine_pack_integer_offset(gpr)).expect("车道偏移"),
                );
                self.store(slot, bits, 8, false);
                trace |= self.lane_trace(&kind, gpr);
                gpr += 1;
            }
        }
        let code = self.raw_pointer(code);
        let blob = self.raw_pointer(blob);
        let trace = self.constant(trace, Type::I64);
        let result_kind = self.constant(result_kind, Type::I64);
        let handle = self.runtime(
            RuntimeCall::Spawn,
            &[code, blob, trace, result_kind],
            &[ValueType::scalar(Type::I64)],
        )?;
        Ok(Computed::Values { ty, values: handle })
    }

    /// 参数包一个车道的 lane map 位：只有受管值才置位，种类沿用 `Provenance::root_kind`。
    fn lane_trace(&self, kind: &ValueType, lane: usize) -> u64 {
        let Some(root_kind) = kind.provenance.and_then(|it| it.root_kind()) else {
            return COROUTINE_PACK_TRACE_NONE;
        };
        coroutine_pack_trace_code(root_kind) << coroutine_pack_trace_shift(lane)
    }

    /// 闭包环境的 placement：由 `EscapeAndPlacement` 的分配点表按当前语句点查。
    ///
    /// 只认「TurnRegion 且带 region 编号」的记录；没有记录或记录不带 region 时回到 LocalHeap，
    /// 保持完整 managed 语义。这两个字段由 placement verifier 保持自洽。
    fn environment_placement(&self) -> (PlacementKind, Option<u32>) {
        self.world
            .placement
            .allocs
            .iter()
            .find(|alloc| {
                alloc.body == self.concrete.generic_body && alloc.statement == self.statement
            })
            .map_or((PlacementKind::LocalHeap, None), |alloc| {
                match alloc.region {
                    Some(region) if alloc.kind == PlacementKind::TurnRegion => {
                        (PlacementKind::TurnRegion, Some(region))
                    }
                    _ => (alloc.kind, None),
                }
            })
    }

    pub(super) fn capture_environment(
        &mut self,
        definition: hir::DefId,
        sources: Option<&[g::Operand]>,
        publish: bool,
    ) -> Result<ValueId, Diagnostic> {
        let owner = self
            .module
            .owners
            .iter()
            .find(|owner| owner.definition == definition)
            .ok_or_else(|| invalid("闭包没有冻结 owner"))?;
        if owner.captures.is_empty() {
            return Ok(self.emit_one(
                Op::IConst(0),
                &[],
                ValueType::pointer(Provenance::GcHeap),
                Origin::None,
            ));
        }
        let (placement, region) = self.environment_placement();
        let shared = placement == PlacementKind::SharedHeap;
        // 压缩判定与世界扫描同源：TurnRegion / Shared 环境不压缩，capture 槽保持全指针。
        let compressed = !shared && self.compressed_environment(definition)?;
        let representation = if shared {
            crate::mono::storage::StorageRepresentation::SharedHandle
        } else if compressed {
            crate::mono::storage::StorageRepresentation::Compressed
        } else {
            crate::mono::storage::StorageRepresentation::Direct
        };
        let mut slots = Vec::with_capacity(owner.captures.len());
        let mut keys = Vec::with_capacity(owner.captures.len());
        for (index, capture) in owner.captures.iter().enumerate() {
            let local_id = if let Some(sources) = sources {
                let Some(g::Operand::Copy(place)) = sources.get(index) else {
                    return Err(invalid("闭包捕获缺少源槽"));
                };
                if !place.is_local() {
                    return Err(invalid("闭包捕获源不是局部槽"));
                }
                place.local
            } else {
                let local = if capture.owner == self.owner.definition {
                    capture.source
                } else {
                    self.owner
                        .captures
                        .iter()
                        .find(|outer| {
                            outer.owner == capture.owner && outer.source == capture.source
                        })
                        .ok_or_else(|| invalid("嵌套 capture 没有传递槽"))?
                        .local
                };
                let local = self
                    .gir
                    .locals
                    .iter()
                    .position(|candidate| candidate.hir_local == Some(local))
                    .ok_or_else(|| invalid("capture 源槽没有 GIR 身份"))?;
                g::LocalId(id(local))
            };
            let ty = self.local_ty(local_id);
            if publish && self.layout(ty).passing.has_resource() {
                // 捕获共享同一 Resource cell，发布只标记控制页，不复制或增加租约。
                let pointer = self.address(g::Place::local(local_id))?.0;
                let descriptor = self.descriptor(ty);
                self.runtime(RuntimeCall::ResourceTransfer, &[pointer, descriptor], &[])?;
            }
            keys.push(self.layout(ty).key);
            slots.push(self.capture_slot(local_id, ty, shared, placement)?);
        }
        // descriptor 是冻结类型表里的真实记录：环境类型在实例闭合期间按同一份规范字节登记，
        // 这里只按键查表，不再自造哈希。
        let shape = crate::mono::storage::environment_shape(
            self.module.definitions[definition.index()].key,
            &keys,
            representation,
        );
        let descriptor = shape.key();
        if self.mono.universe.type_id(&descriptor).is_none() {
            return Err(invalid("闭包环境类型不在冻结类型表"));
        }
        let bytes = u64::try_from(keys.len()).expect("捕获数量适配 u64") * 8;
        self.body.environments.push(crate::body::Environment {
            descriptor,
            bytes,
            // 共享环境的槽是 stable handle，环境自身的移动由 handle 与 forwarding grace 负责，
            // 这里不登记 LocalHeap 的 managed 根；压缩环境的槽是压缩字，按压缩引用种类登记；
            // 其余环境保存 direct cell 地址。
            roots: if shared {
                (0..slots.len())
                    .map(|index| (index as u64 * 8, Provenance::SharedHandle))
                    .collect()
            } else {
                slots
                    .iter()
                    .enumerate()
                    .map(|(index, value)| {
                        (
                            u64::try_from(index).expect("捕获编号") * 8,
                            if compressed {
                                Provenance::CompressedRef
                            } else {
                                self.machine_type(*value).provenance.expect("捕获槽为指针")
                            },
                        )
                    })
                    .collect()
            },
        });
        let environment =
            self.allocate_descriptor(descriptor, 8, bytes, placement, region, compressed)?;
        let payload = if shared {
            self.begin_shared(environment)
        } else {
            environment
        };
        for (index, slot) in slots.into_iter().enumerate() {
            let destination = self.offset(payload, u64::try_from(index).expect("捕获编号") * 8);
            if compressed && !shared {
                let word = self.encode_compressed_word(slot);
                self.store_compressed_slot(destination, word);
            } else {
                self.store(destination, slot, 8, false);
            }
        }
        if shared {
            self.end_shared()?;
        }
        Ok(environment)
    }

    /// 一个捕获在环境槽里的值：direct/compressed 环境存 cell 地址，shared 环境存 stable handle。
    ///
    /// 共享环境的每一个捕获都必须指向**同一个提升后的 cell**：父函数与全部闭包都通过它读写，
    /// 因此源槽还不是 SharedHeap cell 时在这里就地提升（分配 cell、写入当前值、把父函数后续
    /// 访问改到 cell 上）。非共享环境只保存 cell 地址，因此源槽必须是 managed storage，不能是
    /// 当前 frame 的栈地址。
    fn capture_slot(
        &mut self,
        local: g::LocalId,
        ty: u32,
        shared: bool,
        placement: PlacementKind,
    ) -> Result<ValueId, Diagnostic> {
        if shared {
            return self.promote_capture_cell(local, ty);
        }
        match self.storage[local.index()] {
            Storage::Heap { variable, .. } => self.read(variable),
            Storage::Stack { .. } => {
                if placement == PlacementKind::Stack {
                    Ok(self.address(g::Place::local(local))?.0)
                } else {
                    Err(invalid(
                        "逃逸闭包环境不能保存当前 frame 的栈地址：捕获槽必须物化到 managed storage",
                    ))
                }
            }
            Storage::Capture { address } => Ok(address),
            Storage::ReadOnly { .. } | Storage::Values(_) => Err(invalid("捕获槽没有可寻址存储")),
        }
    }

    /// 把捕获槽提升为 SharedHeap cell，返回它的 stable handle。
    fn promote_capture_cell(&mut self, local: g::LocalId, ty: u32) -> Result<ValueId, Diagnostic> {
        if let Storage::Heap {
            variable,
            placement: PlacementKind::SharedHeap,
        } = self.storage[local.index()]
        {
            return self.read(variable);
        }
        let layout = self
            .layout(ty)
            .layout
            .ok_or_else(|| invalid("共享捕获缺少布局"))?;
        let variable = self.shared_promotions[local.index()]
            .ok_or_else(|| invalid("共享捕获源槽缺少提升变量"))?;
        let value = self.read_place(g::Place::local(local))?;
        let handle = self.allocate(ty, layout.size.max(8), PlacementKind::SharedHeap, None)?;
        self.define(variable, handle);
        self.storage[local.index()] = Storage::Heap {
            variable,
            placement: PlacementKind::SharedHeap,
        };
        self.write_shared_place(g::Place::local(local), value)?;
        Ok(handle)
    }

    pub(super) fn erase_function(
        &mut self,
        value: Computed,
        source_ty: u32,
        ty: u32,
    ) -> Result<Computed, Diagnostic> {
        let TypeKind::FunctionItem {
            definition,
            capturing,
            ..
        } = self.kind(source_ty)
        else {
            return Err(invalid("函数擦除没有函数项"));
        };
        let (definition, capturing) = (*definition, *capturing);
        let key = self.function_key(definition, source_ty)?;
        let code = self.emit_one(
            Op::SymbolAddr(Symbol::FunctionAdapter {
                target: key,
                has_environment: capturing,
            }),
            &[],
            ValueType::pointer(Provenance::Code),
            Origin::Symbol,
        );
        let environment = if capturing {
            self.computed_values(value)?[0]
        } else {
            self.emit_one(
                Op::IConst(0),
                &[],
                ValueType::pointer(Provenance::GcHeap),
                Origin::None,
            )
        };
        Ok(Computed::Values {
            ty,
            values: vec![code, environment],
        })
    }

    fn inline_asm(
        &mut self,
        index: u32,
        operands: &[g::Operand],
        ty: u32,
    ) -> Result<Computed, Diagnostic> {
        let assembly = &self.owner.assembly[usize::try_from(index).expect("汇编编号")];
        let mut inputs = Vec::new();
        let mut outputs = Vec::new();
        for (operand, constraint) in operands.iter().zip(&assembly.operands) {
            if constraint.direction == crate::semantics::assembly::Direction::In {
                let value = self.operand(operand)?;
                inputs.extend(self.computed_values(value)?);
            } else {
                let g::Operand::Copy(place) = operand else {
                    return Err(invalid("汇编输出没有 place"));
                };
                let output_ty = self.local_ty(place.local);
                outputs.push((*place, output_ty));
            }
        }
        let mut kinds: Vec<_> = outputs
            .iter()
            .flat_map(|(_, ty)| {
                self.abi_lanes(*ty)
                    .into_iter()
                    .map(|(_, _, kind)| (kind, Origin::None))
            })
            .collect();
        // 裸函数体只有这段汇编：返回值由模板按 ABI 写入返回寄存器。
        let naked = assembly.context == crate::semantics::assembly::AssemblyContext::Naked;
        if naked {
            let result = self.gir.signature.result.0;
            for (_, _, kind) in self.abi_lanes(result) {
                kinds.push((kind, Origin::None));
            }
        }
        let values = self.emit(Op::InlineAsm(index), &inputs, &kinds);
        let mut offset = 0;
        for (place, output_ty) in outputs {
            let count = self.abi_lanes(output_ty).len();
            self.write_place(
                place,
                Computed::Values {
                    ty: output_ty,
                    values: values[offset..offset + count].to_vec(),
                },
            )?;
            offset += count;
        }
        Ok(Computed::Values {
            ty,
            values: if naked {
                values[offset..].to_vec()
            } else {
                Vec::new()
            },
        })
    }
}
