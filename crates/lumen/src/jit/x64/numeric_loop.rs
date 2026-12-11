//! Enter on a backward Jump, after the ordinary templates ran the first iteration.
//! XMM0..5 are volatile on both x64 ABIs. Stack temporaries grow up from XMM0,
//! local slots grow down from XMM5. No calls or observable effects are allowed.
#[path = "numeric_loop/integer.rs"]
mod integer;
use super::{Asm, Op, Source, UpdKind};

const REGS: u8 = 6;

struct Plan {
    slots: Vec<u16>,
    fields: Vec<(usize, u16)>,
}

impl Plan {
    fn build(chunk: &Source<'_>, head: usize, jump: usize) -> Option<Self> {
        let ops = chunk.jit_ops();
        let mut slots = Vec::new();
        let mut fields = Vec::new();
        let mut depth = 0u8;
        let mut peak = 0;
        let mut tested = false;
        for pc in head..jump {
            match ops[pc] {
                Op::LoadLocal(s) | Op::StoreLocal(s) | Op::UpdateLocal(s, _) => {
                    if !slots.contains(&s) {
                        slots.push(s);
                    }
                }
                _ => {}
            }
            match ops[pc] {
                Op::Const(k) => {
                    chunk.jit_const_num(k)?;
                    depth += 1;
                }
                Op::LoadLocal(_) => depth += 1,
                Op::GetPropLocal(slot, ..) => {
                    fields.push((pc, slot));
                    depth += 1;
                }
                Op::StoreLocal(_) if tested => depth = depth.checked_sub(1)?,
                Op::UpdateLocal(_, UpdKind::IncDiscard | UpdKind::DecDiscard) if tested => {
                    peak = peak.max(depth + 1);
                }
                Op::Add
                | Op::Sub
                | Op::Mul
                | Op::Div
                | Op::BitAnd
                | Op::BitOr
                | Op::BitXor
                | Op::Shl
                | Op::Shr
                | Op::UShr
                    if depth >= 2 =>
                {
                    depth -= 1
                }
                Op::Lt | Op::Le | Op::Gt | Op::Ge if depth == 2 && !tested => {
                    if pc + 1 >= jump
                        || !matches!(ops[pc+1], Op::JumpIfFalse(t) if t as usize == jump + 1)
                    {
                        return None;
                    }
                    depth = 0;
                }
                Op::JumpIfFalse(_)
                    if pc > head && matches!(ops[pc - 1], Op::Lt | Op::Le | Op::Gt | Op::Ge) =>
                {
                    tested = true
                }
                _ => return None,
            }
            peak = peak.max(depth);
            if peak as usize + slots.len() + fields.len() > REGS as usize {
                return None;
            }
        }
        (tested && depth == 0 && fields.iter().all(|(_, slot)| !slots.contains(slot)))
            .then_some(Self { slots, fields })
    }

    fn reg(&self, slot: u16) -> u8 {
        REGS - 1 - self.slots.iter().position(|&s| s == slot).unwrap() as u8
    }

    fn flush(&self, a: &mut Asm) {
        for &slot in &self.slots {
            a.bytes(&[0xf2, 0x41, 0x0f, 0x11, 0x87 | self.reg(slot) << 3]);
            a.bytes(&(i32::from(slot) * 16 + 8).to_le_bytes());
        }
    }
}

pub(super) fn constant(a: &mut Asm, dst: u8, bits: u64) {
    a.bytes(&[0x48, 0xb8]); // movabs rax,bits
    a.bytes(&bits.to_le_bytes());
    a.bytes(&[0x66, 0x48, 0x0f, 0x6e, 0xc0 | dst << 3]); // movq xmm,rax
}

pub(super) fn emit(
    a: &mut Asm,
    chunk: &Source<'_>,
    layout: &crate::value::JitLayout,
    pcs: &[usize],
    head: usize,
    jump: usize,
) -> bool {
    if head >= jump || jump + 1 >= pcs.len() || jump - head > 64 {
        return false;
    }
    let Some(plan) = Plan::build(chunk, head, jump) else {
        return false;
    };
    // No heap writes or calls occur in this plan. Validate each own data
    // field once before entering the loop, while all locals are still intact.
    if !plan.fields.is_empty() {
        let Some(offsets) = super::prop_probe_offsets(layout) else {
            return false;
        };
        for (index, &(pc, slot)) in plan.fields.iter().enumerate() {
            let off = i32::from(slot) * 16;
            a.load_byte_r15(off);
            a.bytes(&[0x83, 0xf8, 8]);
            a.jcc(0x85, pcs[head]);
            a.bytes(&[0x4d, 0x8b, 0x9f]); // r11=object
            a.bytes(&(off + 8).to_le_bytes());
            let dst = REGS - 1 - (plan.slots.len() + index) as u8;
            super::numeric_call::field(
                a,
                layout,
                offsets,
                chunk.site(pc).cache,
                None,
                dst,
                pcs[head],
            );
        }
    }
    for &slot in &plan.slots {
        let off = i32::from(slot) * 16;
        a.load_byte_r15(off);
        a.bytes(&[0x83, 0xf8, 4]); // Number
        a.jcc(0x85, pcs[head]);
        a.bytes(&[0xf2, 0x41, 0x0f, 0x10, 0x87 | plan.reg(slot) << 3]);
        a.bytes(&(off + 8).to_le_bytes());
    }
    let start = a.label();
    let exit = a.label();
    let mut bailouts = Vec::new();
    if plan.fields.is_empty() {
        integer::emit(a, chunk, &plan, &chunk.jit_ops()[head..jump], start, exit);
    }
    a.bind(start);
    let mut depth = 0u8;
    for pc in head..jump {
        let op = chunk.jit_ops()[pc];
        match op {
            Op::Const(k) => {
                constant(a, depth, chunk.jit_const_num(k).unwrap());
                depth += 1;
            }
            Op::GetPropLocal(..) => {
                let index = plan.fields.iter().position(|&(p, _)| p == pc).unwrap();
                let src = REGS - 1 - (plan.slots.len() + index) as u8;
                a.bytes(&[0x66, 0x0f, 0x28, 0xc0 | depth << 3 | src]);
                depth += 1;
            }
            Op::LoadLocal(s) => {
                a.bytes(&[0x66, 0x0f, 0x28, 0xc0 | depth << 3 | plan.reg(s)]); // movapd
                depth += 1;
            }
            Op::StoreLocal(s) => {
                depth -= 1;
                a.bytes(&[0x66, 0x0f, 0x28, 0xc0 | plan.reg(s) << 3 | depth]);
            }
            Op::UpdateLocal(s, kind) => {
                constant(a, depth, 1f64.to_bits());
                let opcode = if matches!(kind, UpdKind::IncDiscard) {
                    0x58
                } else {
                    0x5c
                };
                a.bytes(&[0xf2, 0x0f, opcode, 0xc0 | plan.reg(s) << 3 | depth]);
            }
            Op::Add | Op::Sub | Op::Mul | Op::Div => {
                depth -= 1;
                let opcode = match op {
                    Op::Add => 0x58,
                    Op::Sub => 0x5c,
                    Op::Mul => 0x59,
                    _ => 0x5e,
                };
                a.bytes(&[0xf2, 0x0f, opcode, 0xc0 | (depth - 1) << 3 | depth]);
            }
            Op::BitAnd | Op::BitOr | Op::BitXor | Op::Shl | Op::Shr | Op::UShr => {
                let slow = a.label();
                bailouts.push((slow, pc, depth));
                a.bytes(&[0x49, 0xba]);
                a.bytes(&i64::MIN.to_le_bytes());
                for rhs in 0..=1 {
                    // cvttsd2si rax/rcx,xmm. Invalid conversions return i64::MIN.
                    a.bytes(&[0xf2, 0x48, 0x0f, 0x2c, 0xc0 | rhs << 3 | (depth - 2 + rhs)]);
                    a.bytes(&[0x4c, 0x39, 0xd0 | rhs]);
                    a.jcc(0x84, slow);
                }
                depth -= 1;
                a.bitop_result(&op, depth - 1);
            }
            Op::Lt | Op::Le | Op::Gt | Op::Ge => {
                // Compare as > or >= so unordered always takes the false edge.
                let swap = matches!(op, Op::Lt | Op::Le);
                a.bytes(&[0x66, 0x0f, 0x2e, if swap { 0xc8 } else { 0xc1 }]);
                a.jcc(
                    if matches!(op, Op::Lt | Op::Gt) {
                        0x86
                    } else {
                        0x82
                    },
                    exit,
                );
                depth = 0;
            }
            Op::JumpIfFalse(_) => {}
            _ => unreachable!(),
        }
    }
    a.jmp(start);
    a.bind(exit);
    plan.flush(a);
    a.jmp(pcs[jump + 1]);

    // Resume at the failing bit operation, preserving earlier writes and any
    // partially evaluated expression above the original operand stack.
    for (label, pc, depth) in bailouts {
        a.bind(label);
        plan.flush(a);
        for reg in 0..depth {
            a.mov_pair_imm(4, 0);
            a.store_pair_r13(0);
            a.bytes(&[0xf2, 0x41, 0x0f, 0x11, 0x45 | reg << 3, 8]);
            a.add_sp(16);
        }
        a.jmp(pcs[pc]);
    }
    true
}
