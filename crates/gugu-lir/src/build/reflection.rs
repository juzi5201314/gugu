use super::values::Computed;
use super::{Builder, Diagnostic, TypeKind, invalid};
use crate::body::{Condition, Provenance, RuntimeCall, Type, ValueId, ValueType};
use crate::gir::body::{IntrinsicOp, Operand};

impl Builder<'_> {
    fn dyn_address(&mut self, operand: &Operand) -> Result<ValueId, Diagnostic> {
        let mut value = self.operand(operand)?;
        while let TypeKind::Reference(inner) = *self.kind(value.ty()) {
            value = Computed::Address {
                ty: inner,
                address: self.computed_values(value)?[0],
            };
        }
        self.computed_address(value)
    }

    fn dyn_type_id(&mut self, object: ValueId) -> ValueId {
        let metadata = self.offset(object, 8);
        let metadata = self.load(metadata, ValueType::pointer(Provenance::Metadata), 8, false);
        self.load(metadata, ValueType::scalar(Type::I32), 4, false)
    }

    pub(super) fn type_of_protocol(
        &mut self,
        operands: &[Operand],
        dynamic: bool,
        ty: u32,
    ) -> Result<Computed, Diagnostic> {
        let [receiver] = operands else {
            return Err(invalid("Any::type_of 必须有一个接收者"));
        };
        let value = if dynamic {
            let object = self.dyn_address(receiver)?;
            self.dyn_type_id(object)
        } else {
            let receiver = self.operand(receiver)?;
            let TypeKind::Reference(inner) = *self.kind(receiver.ty()) else {
                return Err(invalid("Any::type_of 接收者必须是引用"));
            };
            let key = self.layout(inner).key;
            self.type_id_value(&key)?
        };
        Ok(Computed::Values {
            ty,
            values: vec![value],
        })
    }

    pub(super) fn any_reflection(
        &mut self,
        op: &IntrinsicOp,
        operand: &Operand,
        target: u32,
        ty: u32,
    ) -> Result<Computed, Diagnostic> {
        let object = self.dyn_address(operand)?;
        let actual = self.dyn_type_id(object);
        let target_key = self.layout(target).key;
        let expected = self.type_id_value(&target_key)?;
        let equal = self.compare_value(Condition::Eq, false, actual, expected);
        if *op == IntrinsicOp::Is {
            return Ok(Computed::Values {
                ty,
                values: vec![equal],
            });
        }
        let result = self.temporary(ty)?;
        // Option 的规范变体顺序为 Some(T)、None；失败分支不初始化载荷根。
        self.discriminant_store(result, ty, 1)?;
        let cleanup = self.blocks[self.current.index()].cleanup;
        let found = self.fresh(self.source.clone(), cleanup);
        let end = self.fresh(self.source.clone(), cleanup);
        self.branch(equal, found, end);
        self.current = found;
        let payload = self.load(object, ValueType::pointer(Provenance::GcHeap), 8, false);
        let slot = self.offset(result, self.fields(ty, 0, 1)?[0].0);
        if *op == IntrinsicOp::Downcast {
            // 引用派生使用 PtrOffset 保留载荷基址；PointerCast 不能改变追踪类别。
            let zero = self.constant(0, Type::I64);
            let reference = self.dynamic_offset(payload, zero);
            self.store(slot, reference, 8, false);
        } else {
            self.copy_any_payload(slot, payload, target)?;
        }
        self.discriminant_store(result, ty, 0)?;
        if let Some(slot) = self.value_slot(result) {
            self.root_init_value(slot, 0, ty, result, Some(0))?;
        }
        self.jump(end);
        self.current = end;
        Ok(Computed::Address {
            ty,
            address: result,
        })
    }

    fn copy_any_payload(
        &mut self,
        destination: ValueId,
        source: ValueId,
        ty: u32,
    ) -> Result<(), Diagnostic> {
        let passing = self.layout(ty).passing;
        if passing.has_resource() {
            let descriptor = self.descriptor(ty);
            self.runtime(RuntimeCall::ResourceAcquire, &[source, descriptor], &[])?;
        }
        if passing.has_cow() {
            let descriptor = self.descriptor(ty);
            self.runtime(
                RuntimeCall::CowSnapshot,
                &[destination, source, descriptor],
                &[],
            )?;
        } else {
            self.copy_memory(destination, source, ty)?;
        }
        Ok(())
    }
}
