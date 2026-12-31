//! Fuse a prefix of numeric record updates. Each distinct argument has
//! one shape and length proof. Repeated reads reuse SSA values, including
//! earlier writes to the same field. All guards precede the first store.
use super::super::{emit_prop_receiver, field_copy, numeric_loop, prop_probe_offsets, PropRecv};
use super::{Asm, Graph, Id, Node, Op, Source};
use crate::value::{JitLayout, PROP_ACCESSOR, PROP_WRITABLE};

struct Receiver {
    slot: u16,
    shape: u32,
    highest: u32,
}

struct Write {
    base: usize,
    key: u32,
    offset: usize,
    value: Id,
}

#[derive(Default)]
struct Plan {
    g: Graph,
    objects: Vec<Receiver>,
    writes: Vec<Write>,
    locals: Vec<(u16, Id)>,
}

impl Plan {
    fn address(
        &mut self,
        source: &Source<'_>,
        pc: usize,
        slot: u16,
        layout: &JitLayout,
    ) -> Option<(usize, usize)> {
        let site = source.site(pc);
        if site.cache == 0 {
            return None;
        }
        let st = site
            .preferred
            .filter(|s| s.depth == 0 && s.recv_shape != 0)?;
        let base = match self.objects.iter().position(|o| o.slot == slot) {
            Some(i) => {
                let obj = &mut self.objects[i];
                if obj.shape != st.recv_shape {
                    return None;
                }
                obj.highest = obj.highest.max(st.slot);
                i
            }
            None if self.objects.len() < 2 => {
                self.objects.push(Receiver {
                    slot,
                    shape: st.recv_shape,
                    highest: st.slot,
                });
                self.objects.len() - 1
            }
            _ => return None,
        };
        let offset = (st.slot as usize).checked_mul(layout.entry_size)?;
        i32::try_from(offset.checked_add(layout.entry_accessor.max(layout.entry_value))?).ok()?;
        Some((base, offset))
    }

    fn read(
        &mut self,
        source: &Source<'_>,
        pc: usize,
        slot: u16,
        key: u32,
        layout: &JitLayout,
    ) -> Option<Id> {
        let (base, offset) = self.address(source, pc, slot, layout)?;
        if let Some(w) = self.writes.iter().rev().find(|w| w.key == key) {
            // Distinct parameters may alias. Never use a pre-store snapshot
            // of a field that could have changed through another parameter.
            return (w.base == base && w.offset == offset).then_some(w.value);
        }
        Some(self.g.intern(Node::Field(Some(base), key, offset)))
    }

    fn parse(&mut self, source: &Source<'_>, argc: u16, layout: &JitLayout) -> Option<usize> {
        use Op::*;
        let ops = source.jit_ops();
        let boundary = ops
            .iter()
            .position(|op| matches!(op, JumpIfFalse(_) | Jump(_) | Return | ReturnUndef))?;
        let exit = ops[..boundary]
            .iter()
            .rposition(|op| matches!(op, AppendProp(..) | SetPropDrop(..)))?
            + 1;
        if exit < 8 || layout.entry_accessor != layout.entry_writable {
            return None;
        }
        let mut stack = Vec::new();
        let mut target = None;
        let mut pc = 0;
        while pc < exit {
            let at = pc;
            pc += 1;
            let value = match ops[at] {
                LoadLocal(s) if s < argc && matches!(ops.get(pc), Some(Dup)) => {
                    if !stack.is_empty() || target.is_some() {
                        return None;
                    }
                    let GetProp(key, _) = *ops.get(pc + 1)? else {
                        return None;
                    };
                    let old = self.read(source, pc + 1, s, key, layout)?;
                    target = Some((s, key, old));
                    pc += 2;
                    old
                }
                LoadLocal(s) if s < argc => self.g.intern(Node::Local(s)),
                LoadLocal(s) => self.locals.iter().rev().find(|(slot, _)| *slot == s)?.1,
                StoreLocal(s) if s >= argc => {
                    if stack.len() != 1 || target.is_some() {
                        return None;
                    }
                    self.locals.push((s, stack.pop()?));
                    continue;
                }
                GetPropLocal(s, key, _) if s < argc => {
                    if matches!(ops[pc], GetProp(..)) {
                        if !self.writes.is_empty() {
                            return None;
                        }
                        pc += 1;
                        self.g.intern(Node::Field(None, key, at))
                    } else {
                        self.read(source, at, s, key, layout)?
                    }
                }
                Const(k) => self.g.intern(Node::Constant(source.jit_const_num(k)?)),
                op @ (Add | Sub | Mul | Div) => {
                    let r = stack.pop()?;
                    self.g
                        .intern(Node::Binary(numeric_loop::arithmetic(op)?, stack.pop()?, r))
                }
                op @ (AppendProp(key, _) | SetPropDrop(key, _)) => {
                    let (slot, name, old) = target.take()?;
                    let mut value = stack.pop()?;
                    if matches!(op, AppendProp(..)) {
                        if stack.pop()? != old {
                            return None;
                        }
                        value = self.g.intern(Node::Binary(0x58, old, value));
                    }
                    if key != name || !stack.is_empty() {
                        return None;
                    }
                    let (base, offset) = self.address(source, at, slot, layout)?;
                    self.writes.push(Write {
                        base,
                        key,
                        offset,
                        value,
                    });
                    continue;
                }
                _ => return None,
            };
            stack.push(value);
        }
        if pc != exit || !stack.is_empty() || target.is_some() {
            return None;
        }
        if matches!(ops[exit], ReturnUndef) {
            self.locals.clear();
        }
        Some(exit)
    }
}

pub(super) fn emit(
    a: &mut Asm,
    source: &Source<'_>,
    pcs: &[usize],
    argc: u16,
    layout: &JitLayout,
) -> Option<()> {
    let offsets = prop_probe_offsets(layout)?;
    let mut plan = Plan::default();
    let exit = plan.parse(source, argc, layout)?;
    let mut roots = plan.writes.iter().map(|w| w.value).collect::<Vec<_>>();
    roots.extend(plan.locals.iter().map(|&(_, v)| v));
    let regs = plan.g.allocate_many::<8>(&roots)?;
    // Every load must be checked, even if an arithmetic result is dead.
    if regs.iter().any(Option::is_none) {
        return None;
    }
    let reg = |id: Id| regs[id].unwrap();
    let miss = a.label();
    for (i, obj) in plan.objects.iter().enumerate() {
        emit_prop_receiver(a, PropRecv::Slot(obj.slot), miss);
        let body = offsets[0];
        a.ordinary(
            2,
            body + offsets[2],
            body + offsets[1],
            layout.exotic_none_tag,
            miss,
        );
        a.mem(&[0x41, 0x81], 0xba, body + offsets[3]);
        a.bytes(&obj.shape.to_le_bytes());
        a.jcc(0x85, miss);
        a.mem(&[0x49, 0x81], 0xba, body + offsets[6]);
        a.bytes(&obj.highest.to_le_bytes());
        a.jcc(0x86, miss);
        a.entries(layout, body + offsets[5], 2, 0);
        a.bytes(&[0x48, 0x89, 0xc6 + i as u8]); // rsi/rdi = entries
    }
    for (id, &node) in plan.g.nodes.iter().enumerate() {
        let dst = reg(id);
        match node {
            Node::Local(s) => {
                a.load_byte_r15(i32::from(s) * 16);
                a.bytes(&[0x83, 0xf8, 4]);
                a.jcc(0x85, miss);
                numeric_loop::frame_number(a, 0x10, dst, s);
            }
            Node::Field(base, _, off) => {
                if let Some(b) = base {
                    let rm = 0x86 + b as u8;
                    a.mem(&[0xf6], rm, off as i32 + offsets[8]);
                    a.bytes(&[PROP_ACCESSOR as u8]);
                    a.jcc(0x85, miss);
                    a.mem(&[0xf2, 0x0f, 0x10], rm | dst << 3, off as i32 + offsets[9]);
                } else {
                    let Op::GetPropLocal(slot, ..) = source.jit_ops()[off] else {
                        unreachable!()
                    };
                    field_copy::borrow_chain(
                        a,
                        source,
                        layout,
                        offsets,
                        off,
                        off + 2,
                        PropRecv::Slot(slot),
                        miss,
                    );
                    a.bytes(&[0x66, 0x48, 0x0f, 0x6e, 0xc2 | dst << 3]);
                }
                a.bytes(&[0x66, 0x0f, 0x2e, 0xc0 | dst << 3 | dst]);
                a.jcc(0x8a, miss);
            }
            Node::Constant(bits) => numeric_loop::constant(a, dst, bits),
            Node::Binary(op, l, r) => {
                if dst != reg(l) {
                    a.bytes(&[0x66, 0x0f, 0x28, 0xc0 | dst << 3 | reg(l)]);
                }
                a.bytes(&[0xf2, 0x0f, op, 0xc0 | dst << 3 | reg(r)]);
            }
            _ => unreachable!(),
        }
    }
    for &(s, _) in &plan.locals {
        a.load_byte_r15(i32::from(s) * 16);
        a.bytes(&[0x83, 0xf8, 4]);
        a.jcc(0x87, miss);
    }
    for w in &plan.writes {
        a.mem(&[0xf6], 0x86 + w.base as u8, w.offset as i32 + offsets[8]);
        a.bytes(&[PROP_WRITABLE as u8]);
        a.jcc(0x84, miss);
        let r = reg(w.value);
        a.bytes(&[0x66, 0x0f, 0x2e, 0xc0 | r << 3 | r]);
        a.jcc(0x8a, miss); // NaN needs the ordinary packed-value encoder
    }
    for w in &plan.writes {
        a.mem(
            &[0xf2, 0x0f, 0x11],
            (0x86 + w.base as u8) | reg(w.value) << 3,
            w.offset as i32 + offsets[9],
        );
    }
    for &(s, v) in &plan.locals {
        a.mem(&[0x41, 0xc6], 0x87, i32::from(s) * 16);
        a.bytes(&[4]);
        numeric_loop::frame_number(a, 0x11, reg(v), s);
    }
    a.jmp(pcs[exit]);
    a.bind(miss);
    Some(())
}
