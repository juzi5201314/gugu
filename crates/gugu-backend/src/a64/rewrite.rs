//! Physical rewrite using reserved x16/x17 only; never borrow a live allocated register.
use super::{
    Error,
    alloc::Allocation,
    frame::Frame,
    inst::{Address, AddressMode, Extend, Inst, Operand, Shift},
    layout,
    machine::{self, Access, Function, Item, MOperand, MReg},
    reg::{Reg, Width},
};
use crate::regalloc::{
    Location, PhysReg, Placement,
    parallel::{self, Copy, CopyPolicy, CycleBreak},
};

pub fn rewrite(
    function: &Function,
    allocation: &Allocation,
    frame: &Frame,
) -> Result<Vec<layout::Item>, Error> {
    Ok(rewrite_runtime(function, allocation, frame, None)?.0)
}

pub(crate) fn rewrite_runtime(
    function: &Function,
    allocation: &Allocation,
    frame: &Frame,
    bindings: Option<&super::glue::RuntimeBindings>,
) -> Result<(Vec<layout::Item>, Vec<super::sites::Anchor>), Error> {
    let mut out = Vec::new();
    let mut runtime = super::sites::Emitter::new(bindings, function.blocks.len())?;
    if bindings.is_some()
        && !frame.unchecked_leaf
        && (function.checked_entry || frame.required_frame != 0)
    {
        runtime.entry(&mut out, frame.required_frame)?;
    }
    prologue(&mut out, frame)?;
    for offset in frame.init_bytes.clone() {
        init_byte(&mut out, offset, false)?;
    }
    if function.entry != 0 {
        out.push(layout::Item::Branch {
            form: machine::form("b")?,
            operands: vec![],
            target: function.entry as u32,
        });
    }
    let transfers = split_transfers(
        allocation,
        function.blocks.iter().map(|block| block.items.len()).sum(),
    );
    let mut point = 0;
    for (index, block) in function.blocks.iter().enumerate() {
        out.push(layout::Item::Label(index as u32));
        for site in &block.items {
            let position = point * 2;
            let moves = &transfers[point as usize];
            point += 1;
            for &(load, reg, slot) in moves {
                if load {
                    stack(&mut out, true, reg, offset(frame, slot)?)?;
                }
            }
            if let Item::Poll { block, instruction } = site.item {
                runtime
                    .poll(&mut out, block, instruction)
                    .map_err(|e| e.context(&site.context))?;
                continue;
            }
            rewrite_item(
                &mut out,
                &site.item,
                allocation,
                frame,
                &mut runtime,
                position,
            )
            .map_err(|e| e.context(&site.context))?;
            for &(load, reg, slot) in moves {
                if !load {
                    stack(&mut out, false, reg, offset(frame, slot)?)?;
                }
            }
        }
    }
    Ok((out, runtime.anchors))
}

fn split_transfers(allocation: &Allocation, points: usize) -> Vec<Vec<(bool, u8, u32)>> {
    let mut result = vec![Vec::new(); points];
    for value in &allocation.values {
        let Some(Location::Slot(slot)) = value.location() else {
            continue;
        };
        for segment in &value.registers {
            if segment.load {
                result[(segment.start / 2) as usize].push((true, segment.reg.0, slot));
            }
            if segment.store {
                result[(segment.end / 2) as usize].push((false, segment.reg.0, slot));
            }
        }
    }
    result
}

pub(super) fn emit(
    out: &mut Vec<layout::Item>,
    key: &str,
    operands: Vec<Operand>,
) -> Result<(), Error> {
    out.push(layout::Item::Inst(machine::inst(key, operands)?));
    Ok(())
}

pub fn constant(out: &mut Vec<layout::Item>, dest: u8, bits: u64) -> Result<(), Error> {
    let halves = (0..4)
        .map(|i| ((bits >> (i * 16)) & 0xffff) as u16)
        .collect::<Vec<_>>();
    let invert = halves.iter().filter(|h| **h != 0xffff).count()
        < halves.iter().filter(|h| **h != 0).count();
    let fill = if invert { 0xffff } else { 0 };
    let first = halves.iter().position(|h| *h != fill).unwrap_or(0);
    emit(
        out,
        if invert { "movn.X" } else { "movz.X" },
        vec![
            Operand::Reg(Reg::x(dest)),
            Operand::Wide {
                imm16: if invert {
                    !halves[first]
                } else {
                    halves[first]
                },
                shift: first as u8 * 16,
            },
        ],
    )?;
    for (index, half) in halves.iter().enumerate() {
        if index != first && *half != fill {
            emit(
                out,
                "movk.X",
                vec![
                    Operand::Reg(Reg::x(dest)),
                    Operand::Wide {
                        imm16: *half,
                        shift: index as u8 * 16,
                    },
                ],
            )?;
        }
    }
    Ok(())
}

pub(super) fn adjust(
    out: &mut Vec<layout::Item>,
    dest: Reg,
    source: Reg,
    bytes: u32,
    subtract: bool,
) -> Result<(), Error> {
    let high = bytes >> 12;
    let low = bytes & 4095;
    let key = if subtract { "sub.X.imm" } else { "add.X.imm" };
    if high > 4095 {
        let scratch = match dest.kind {
            super::reg::RegKind::Gpr(id) if dest != source => id,
            _ => {
                if source == Reg::x(17) {
                    16
                } else {
                    17
                }
            }
        };
        constant(out, scratch, u64::from(bytes))?;
        return emit(
            out,
            if subtract {
                "sub.X.extend"
            } else {
                "add.X.extend"
            },
            vec![
                Operand::Reg(dest),
                Operand::Reg(source),
                Operand::Reg(Reg::x(scratch)),
                Operand::Extend(Extend::Uxtx, 0),
            ],
        );
    }
    let mut base = source;
    if high != 0 {
        emit(
            out,
            key,
            vec![
                Operand::Reg(dest),
                Operand::Reg(base),
                Operand::AddImm {
                    imm12: high as u16,
                    shift12: true,
                },
            ],
        )?;
        base = dest;
    }
    if low != 0 || high == 0 {
        emit(
            out,
            key,
            vec![
                Operand::Reg(dest),
                Operand::Reg(base),
                Operand::AddImm {
                    imm12: low as u16,
                    shift12: false,
                },
            ],
        )?;
    }
    Ok(())
}

pub(super) fn stack(
    out: &mut Vec<layout::Item>,
    load: bool,
    reg: u8,
    offset: u32,
) -> Result<(), Error> {
    if reg >= 32 {
        return super::fp::stack(out, load, reg, Width::Q, offset);
    }
    let (base, offset) = if offset.is_multiple_of(8) && offset <= 32760 {
        (Reg::sp(Width::X), offset)
    } else {
        let address = if load {
            reg
        } else if reg == 17 {
            16
        } else {
            17
        };
        adjust(out, Reg::x(address), Reg::sp(Width::X), offset, false)?;
        (Reg::x(address), 0)
    };
    emit(
        out,
        if load {
            "ldr.X.Unsigned"
        } else {
            "str.X.Unsigned"
        },
        vec![
            Operand::Reg(Reg::x(reg)),
            Operand::Address(Address {
                base,
                mode: AddressMode::Unsigned(i64::from(offset)),
            }),
        ],
    )
}

fn prologue(out: &mut Vec<layout::Item>, frame: &Frame) -> Result<(), Error> {
    if frame.size == 0 {
        return Ok(());
    }
    adjust(out, Reg::sp(Width::X), Reg::sp(Width::X), frame.size, true)?;
    stack(out, false, 29, frame.record)?;
    stack(out, false, 30, frame.record + 8)?;
    for (reg, offset) in &frame.saves {
        super::fp::stack(
            out,
            false,
            *reg,
            if *reg >= 32 { Width::D } else { Width::X },
            *offset,
        )?;
    }
    adjust(out, Reg::x(29), Reg::sp(Width::X), frame.record, false)
}

fn restore(out: &mut Vec<layout::Item>, frame: &Frame) -> Result<(), Error> {
    if frame.size != 0 {
        for (reg, offset) in &frame.saves {
            super::fp::stack(
                out,
                true,
                *reg,
                if *reg >= 32 { Width::D } else { Width::X },
                *offset,
            )?;
        }
        stack(out, true, 29, frame.record)?;
        stack(out, true, 30, frame.record + 8)?;
        adjust(out, Reg::sp(Width::X), Reg::sp(Width::X), frame.size, false)?;
    }
    Ok(())
}

pub(super) fn location(reg: MReg, allocation: &Allocation) -> Result<Option<Location>, Error> {
    location_at(reg, allocation, u32::MAX)
}

fn location_at(
    reg: MReg,
    allocation: &Allocation,
    position: u32,
) -> Result<Option<Location>, Error> {
    match reg {
        MReg::Physical(id) if id < 64 && id != 31 => Ok(Some(Location::Reg(PhysReg(id)))),
        MReg::Physical(_) => Err(super::error("invalid physical GPR")),
        MReg::Virtual(id) => match allocation.values.get(id as usize) {
            Some(value) if value.placement == Placement::Dead => Ok(None),
            Some(value) if value.location_at(position).is_some() => Ok(value.location_at(position)),
            _ => Err(super::error(
                "missing allocation or unexpected rematerialization",
            )),
        },
    }
}

pub(super) fn offset(frame: &Frame, slot: u32) -> Result<u32, Error> {
    if slot == u32::MAX {
        return Ok(frame.copy_scratch);
    }
    frame
        .spills
        .get(slot as usize)
        .copied()
        .ok_or_else(|| super::error("unknown spill slot"))
}

pub(super) fn move_loc(
    out: &mut Vec<layout::Item>,
    src: Location,
    dst: Location,
    frame: &Frame,
    class: crate::regalloc::Class,
) -> Result<(), Error> {
    match (src, dst) {
        (Location::Reg(src), Location::Reg(dst)) => {
            if src != dst {
                if class == super::abi::FPR {
                    return emit(
                        out,
                        "orr.Q",
                        vec![
                            Operand::Reg(super::fp::reg(dst.0, Width::Q)),
                            Operand::Reg(super::fp::reg(src.0, Width::Q)),
                            Operand::Reg(super::fp::reg(src.0, Width::Q)),
                        ],
                    );
                }
                emit(
                    out,
                    "orr.X.shift",
                    vec![
                        Operand::Reg(Reg::x(dst.0)),
                        Operand::Reg(Reg::zr(Width::X)),
                        Operand::Reg(Reg::x(src.0)),
                        Operand::Shift(Shift::Lsl, 0),
                    ],
                )?;
            }
            Ok(())
        }
        (Location::Slot(src), Location::Reg(dst)) => stack(out, true, dst.0, offset(frame, src)?),
        (Location::Reg(src), Location::Slot(dst)) => stack(out, false, src.0, offset(frame, dst)?),
        (Location::Slot(src), Location::Slot(dst)) => {
            let scratch = if class == super::abi::FPR { 63 } else { 17 };
            stack(out, true, scratch, offset(frame, src)?)?;
            stack(out, false, scratch, offset(frame, dst)?)
        }
    }
}

struct Policy<'a>(&'a Frame);
impl CopyPolicy<Location, crate::regalloc::Class> for Policy<'_> {
    fn break_cycle(
        &self,
        saved: Location,
        class: crate::regalloc::Class,
        _: &[Copy<Location, crate::regalloc::Class>],
    ) -> CycleBreak<Location, crate::regalloc::Class> {
        use crate::regalloc::RegisterFile;
        let holder = if self.0.size > 32752 && class == super::abi::GPR {
            Location::Slot(u32::MAX)
        } else {
            Location::Reg(
                super::abi::A64Registers
                    .copy_scratch(class)
                    .unwrap_or(PhysReg(16)),
            )
        };
        CycleBreak {
            holder,
            saves: vec![Copy {
                src: saved,
                dst: holder,
                ty: class,
            }],
            uses_scratch: false,
        }
    }
}

pub(super) fn rewrite_item(
    out: &mut Vec<layout::Item>,
    item: &Item,
    allocation: &Allocation,
    frame: &Frame,
    runtime: &mut super::sites::Emitter<'_>,
    position: u32,
) -> Result<(), Error> {
    match item {
        Item::Memory(kind) => super::memory::lower(*kind, out, runtime),
        Item::TrapIf { condition } => {
            let reg = match location(MReg::Virtual(*condition), allocation)? {
                Some(Location::Reg(reg)) => reg.0,
                Some(Location::Slot(slot)) => {
                    stack(out, true, 16, offset(frame, slot)?)?;
                    16
                }
                None => return Err(super::error("missing trap condition allocation")),
            };
            let done = runtime.label()?;
            out.push(layout::Item::Branch {
                form: machine::form("cbz.X")?,
                operands: vec![Operand::Reg(Reg::x(reg))],
                target: done,
            });
            emit(out, "brk", vec![Operand::Imm(0)])?;
            out.push(layout::Item::Label(done));
            Ok(())
        }
        Item::ForeignCall { .. } => {
            super::foreign_emit::lower(item, allocation, frame, runtime, out)
        }
        Item::ForeignLeaf { .. } => {
            super::foreign_leaf::lower(item, allocation, frame, runtime, out)
        }
        Item::Atomic(atomic) => atomic.emit(out, runtime),
        Item::RootInit {
            slot,
            bit,
            initialized,
        } => {
            let offset = frame
                .init_bases
                .get(*slot as usize)
                .copied()
                .flatten()
                .and_then(|base| base.checked_add(*bit))
                .filter(|offset| *offset < frame.size)
                .ok_or_else(|| super::error("invalid root initialization byte"))?;
            init_byte(out, offset, *initialized)
        }
        Item::Poll { .. } => Err(super::error("poll requires runtime bindings")),
        Item::Constant { dest, .. }
        | Item::StackAddr { dest, .. }
        | Item::SymbolAddr { dest, .. } => {
            let Some(loc) = location_at(MReg::Virtual(*dest), allocation, position)? else {
                return Ok(());
            };
            let reg = match loc {
                Location::Reg(reg) => reg.0,
                Location::Slot(_) => 16,
            };
            if let Item::Constant { bits, .. } = item {
                constant(out, reg, *bits)?;
            } else if let Item::SymbolAddr { symbol, .. } = item {
                let target = Operand::Target(super::inst::Target::Symbol {
                    name: symbol.clone(),
                    addend: 0,
                });
                emit(out, "adrp", vec![Operand::Reg(Reg::x(reg)), target.clone()])?;
                emit(
                    out,
                    "add.X.imm",
                    vec![Operand::Reg(Reg::x(reg)), Operand::Reg(Reg::x(reg)), target],
                )?;
            } else if let Item::StackAddr {
                slot, root_init, ..
            } = item
            {
                let offset = if *root_init {
                    frame
                        .init_bases
                        .get(*slot as usize)
                        .copied()
                        .flatten()
                        .ok_or_else(|| super::error("unknown root initialization slot"))?
                } else {
                    *frame
                        .locals
                        .get(*slot as usize)
                        .ok_or_else(|| super::error("unknown local frame slot"))?
                };
                adjust(out, Reg::x(reg), Reg::sp(Width::X), offset, false)?;
            }
            if let Location::Slot(slot) = loc {
                stack(out, false, reg, offset(frame, slot)?)?;
            }
            Ok(())
        }
        Item::Incoming { dest, index } => {
            let Some(loc) = location_at(MReg::Virtual(*dest), allocation, position)? else {
                return Ok(());
            };
            let reg = match loc {
                Location::Reg(reg) => reg.0,
                Location::Slot(_) => {
                    if super::abi::class(allocation.types[*dest as usize]) == super::abi::FPR {
                        62
                    } else {
                        16
                    }
                }
            };
            let at = index
                .checked_add(frame.size)
                .ok_or_else(|| super::error("incoming stack argument offset overflow"))?;
            super::fp::stack(
                out,
                true,
                reg,
                super::fp::width(allocation.types[*dest as usize]),
                at,
            )?;
            if let Location::Slot(slot) = loc {
                stack(out, false, reg, offset(frame, slot)?)?;
            }
            Ok(())
        }
        Item::Copies(pairs) => {
            let mut moves = Vec::new();
            for (src, dst) in pairs {
                if let Some(dst) = location(*dst, allocation)? {
                    let src = location(*src, allocation)?
                        .ok_or_else(|| super::error("copy reads dead value"))?;
                    let class = match dst {
                        Location::Reg(reg) if reg.0 >= 32 => super::abi::FPR,
                        Location::Slot(slot)
                            if allocation
                                .slots
                                .slots
                                .get(slot as usize)
                                .is_some_and(|s| s.size == 16) =>
                        {
                            super::abi::FPR
                        }
                        _ => super::abi::GPR,
                    };
                    moves.push(Copy {
                        src,
                        dst,
                        ty: class,
                    });
                }
            }
            let plan = parallel::resolve_copies(&moves, &Policy(frame), true)
                .map_err(super::alloc::shared)?;
            for mov in plan.moves {
                move_loc(out, mov.src, mov.dst, frame, mov.ty)?;
            }
            Ok(())
        }
        Item::Call {
            suspend,
            target,
            callee,
            dispatch,
            arguments,
            results,
            safepoint,
            landing,
        } => {
            // 间接/派发调用：目标入口先物化到 x8（在参数装填前，避免被覆盖）。
            // 不能用 x16/x17：它们是并行拷贝组的破环/槽间暂存；x8 不参与装填与拷贝。
            if let Some(callee) = callee {
                let src = location(MReg::Virtual(*callee), allocation)?
                    .ok_or_else(|| super::error("call reads dead callee"))?;
                move_loc(out, src, Location::Reg(PhysReg(8)), frame, super::abi::GPR)?;
            } else if let Some(dispatch) = dispatch {
                let src = location(MReg::Virtual(dispatch.receiver), allocation)?
                    .ok_or_else(|| super::error("call reads dead receiver"))?;
                move_loc(out, src, Location::Reg(PhysReg(16)), frame, super::abi::GPR)?;
                if dispatch.vtable_offset != 0 {
                    emit(
                        out,
                        "ldr.X.Unsigned",
                        vec![
                            Operand::Reg(Reg::x(16)),
                            Operand::Address(Address {
                                base: Reg::x(16),
                                mode: AddressMode::Unsigned(i64::from(dispatch.vtable_offset)),
                            }),
                        ],
                    )?;
                }
                emit(
                    out,
                    "ldr.X.Unsigned",
                    vec![
                        Operand::Reg(Reg::x(8)),
                        Operand::Address(Address {
                            base: Reg::x(16),
                            mode: AddressMode::Unsigned(i64::from(dispatch.slot_offset)),
                        }),
                    ],
                )?;
            }
            arguments_to_abi(out, arguments, allocation, frame, false, runtime)?;
            let kind = if *suspend {
                super::sites::SiteKind::SuspendResume
            } else {
                super::sites::SiteKind::CallReturn
            };
            if let Some((block, instruction)) = safepoint {
                if callee.is_some() || dispatch.is_some() {
                    runtime.call_register(
                        out,
                        8,
                        kind,
                        Some(*block),
                        Some(*instruction),
                        *landing,
                    )?;
                } else {
                    runtime.call(
                        out,
                        target.clone(),
                        kind,
                        Some(*block),
                        Some(*instruction),
                        *landing,
                    )?;
                }
            } else if callee.is_some() || dispatch.is_some() {
                emit(out, "blr", vec![Operand::Reg(Reg::x(8))])?;
            } else {
                out.push(layout::Item::SymbolBranch {
                    target: target.clone(),
                    link: true,
                });
            }
            let result_registers =
                super::abi::results(results.iter().map(|id| allocation.types[*id as usize]))?;
            rewrite_item(
                out,
                &Item::Copies(
                    results
                        .iter()
                        .zip(result_registers)
                        .map(|(value, id)| (MReg::Physical(id), MReg::Virtual(*value)))
                        .collect(),
                ),
                allocation,
                frame,
                runtime,
                position,
            )
        }
        Item::TailCall { target, arguments } => {
            arguments_to_abi(out, arguments, allocation, frame, true, runtime)?;
            restore(out, frame)?;
            out.push(layout::Item::SymbolBranch {
                target: target.clone(),
                link: false,
            });
            Ok(())
        }
        Item::Return => {
            restore(out, frame)?;
            emit(out, "ret", vec![Operand::Reg(Reg::x(30))])
        }
        Item::Inst(inst) => {
            let operands = rewrite_operands(out, &inst.operands, allocation, frame, position)?;
            out.push(layout::Item::Inst(Inst::new(inst.form, operands.operands)));
            for (reg, slot) in operands.stores {
                stack(out, false, reg, offset(frame, slot)?)?;
            }
            Ok(())
        }
        Item::Branch {
            form,
            operands,
            target,
        } => {
            let operands = rewrite_operands(out, operands, allocation, frame, position)?;
            if !operands.stores.is_empty() {
                return Err(super::error("branch cannot define a virtual register"));
            }
            out.push(layout::Item::Branch {
                form: *form,
                operands: operands.operands,
                target: *target,
            });
            Ok(())
        }
    }
}

fn init_byte(out: &mut Vec<layout::Item>, offset: u32, initialized: bool) -> Result<(), Error> {
    constant(out, 16, u64::from(initialized))?;
    let (base, offset) = if offset <= 4095 {
        (Reg::sp(Width::X), offset)
    } else {
        adjust(out, Reg::x(17), Reg::sp(Width::X), offset, false)?;
        (Reg::x(17), 0)
    };
    emit(
        out,
        "strb.W.Unsigned",
        vec![
            Operand::Reg(Reg::w(16)),
            Operand::Address(Address {
                base,
                mode: AddressMode::Unsigned(i64::from(offset)),
            }),
        ],
    )
}

fn arguments_to_abi(
    out: &mut Vec<layout::Item>,
    arguments: &[u32],
    allocation: &Allocation,
    frame: &Frame,
    tail: bool,
    runtime: &mut super::sites::Emitter<'_>,
) -> Result<(), Error> {
    let (locations, _) =
        super::abi::arguments(arguments.iter().map(|id| allocation.types[*id as usize]))?;
    for (value, argument) in arguments.iter().zip(&locations) {
        let super::abi::Argument::Stack(at) = argument else {
            continue;
        };
        let src = location(MReg::Virtual(*value), allocation)?
            .ok_or_else(|| super::error("call reads dead argument"))?;
        let reg = match src {
            Location::Reg(reg) => reg.0,
            Location::Slot(slot) => {
                let reg = if super::abi::class(allocation.types[*value as usize]) == super::abi::FPR
                {
                    62
                } else {
                    16
                };
                stack(out, true, reg, offset(frame, slot)?)?;
                reg
            }
        };
        let at = at
            .checked_add(if tail { frame.size } else { 0 })
            .ok_or_else(|| super::error("outgoing argument offset overflow"))?;
        super::fp::stack(
            out,
            false,
            reg,
            super::fp::width(allocation.types[*value as usize]),
            at,
        )?;
    }
    rewrite_item(
        out,
        &Item::Copies(
            arguments
                .iter()
                .zip(locations)
                .filter_map(|(value, location)| match location {
                    super::abi::Argument::Register(id) => {
                        Some((MReg::Virtual(*value), MReg::Physical(id)))
                    }
                    _ => None,
                })
                .collect(),
        ),
        allocation,
        frame,
        runtime,
        u32::MAX,
    )
}

struct Operands {
    operands: Vec<Operand>,
    stores: Vec<(u8, u32)>,
}

fn rewrite_operands(
    out: &mut Vec<layout::Item>,
    operands: &[MOperand],
    allocation: &Allocation,
    frame: &Frame,
    position: u32,
) -> Result<Operands, Error> {
    let mut loaded = Vec::<(MReg, u8)>::new();
    for operand in operands {
        let source = match operand {
            MOperand::Reg(reg, _, Access::Read | Access::ReadWrite) | MOperand::Address(reg) => {
                Some(*reg)
            }
            _ => None,
        };
        if let Some(source) = source
            && !loaded.iter().any(|(id, _)| *id == source)
            && let Some(Location::Slot(slot)) = location_at(source, allocation, position)?
        {
            let fp = allocation
                .values
                .get(match source {
                    MReg::Virtual(id) => id as usize,
                    _ => usize::MAX,
                })
                .is_some_and(|v| v.class == super::abi::FPR);
            let count = loaded.iter().filter(|(_, reg)| (*reg >= 32) == fp).count();
            if count >= if fp { 3 } else { 2 } {
                return Err(super::error(
                    "instruction exceeds two reserved spill-read temporaries",
                ));
            }
            let reg = if fp { 61 } else { 16 } + count as u8;
            stack(out, true, reg, offset(frame, slot)?)?;
            loaded.push((source, reg));
        }
    }
    let mut stores = Vec::new();
    let mut final_operands = Vec::new();
    for operand in operands {
        let (reg, width, write) = match operand {
            MOperand::Fixed(operand) => {
                final_operands.push(operand.clone());
                continue;
            }
            MOperand::Reg(reg, width, access) => (*reg, *width, !matches!(access, Access::Read)),
            MOperand::Address(reg) => (*reg, Width::X, false),
        };
        let physical = match location_at(reg, allocation, position)?
            .ok_or_else(|| super::error("instruction uses dead value"))?
        {
            Location::Reg(reg) => reg.0,
            Location::Slot(slot) => {
                let physical = loaded.iter().find(|(source, _)| *source == reg).map_or(
                    if allocation
                        .values
                        .get(match reg {
                            MReg::Virtual(id) => id as usize,
                            _ => usize::MAX,
                        })
                        .is_some_and(|v| v.class == super::abi::FPR)
                    {
                        62
                    } else {
                        16
                    },
                    |(_, reg)| *reg,
                );
                if write {
                    stores.push((physical, slot));
                }
                physical
            }
        };
        let physical = super::fp::reg(physical, width);
        final_operands.push(if matches!(operand, MOperand::Address(_)) {
            Operand::Address(Address {
                base: physical,
                mode: AddressMode::Unsigned(0),
            })
        } else {
            Operand::Reg(physical)
        });
    }
    Ok(Operands {
        operands: final_operands,
        stores,
    })
}
