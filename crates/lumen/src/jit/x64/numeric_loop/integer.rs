//! Speculate only on bitwise loops, where staying in integer registers removes
//! repeated ToInt32 conversions. The loop has no calls, heap effects or stack
//! writes. Keep the entry XMM locals unchanged until success so any failed
//! speculation can restart in the double loop without replaying JS effects.
use super::{Asm, Op, Plan, Source, UpdKind};

// Leave ecx for the shift count and guard scratch. The last two
// registers are volatile only on SysV (Win64 plans stop at six).
const GP: [u8; 8] = [0, 2, 8, 9, 10, 11, 6, 7];

fn rr(a: &mut Asm, opcode: &[u8], reg: u8, rm: u8) {
    let rex = 0x40 | (reg >> 3) << 2 | (rm >> 3);
    if rex != 0x40 {
        a.bytes(&[rex]);
    }
    a.bytes(opcode);
    a.bytes(&[0xc0 | (reg & 7) << 3 | (rm & 7)]);
}

fn as_i32(bits: u64) -> Option<i32> {
    let i = f64::from_bits(bits) as i32;
    ((i as f64).to_bits() == bits).then_some(i)
}

/// Reverse the verified stack effects to find results whose only consumers
/// truncate to 32 bits. A sum/difference of two i32s is exact in f64, so its
/// low word is sufficient in that case. All locals are observable at exit.
fn truncated_results(plan: &Plan, ops: &[Op]) -> u64 {
    let mut exact = [true; GP.len()];
    let mut stack = Vec::with_capacity(GP.len());
    let mut mask = 0;
    for (pc, &op) in ops.iter().enumerate().rev() {
        match op {
            Op::Const(_) => {
                stack.pop();
            }
            Op::LoadLocal(s) => exact[plan.reg(s) as usize] |= stack.pop().unwrap(),
            Op::StoreLocal(s) => {
                let slot = &mut exact[plan.reg(s) as usize];
                stack.push(*slot);
                *slot = false;
            }
            Op::UpdateLocal(s, _) => exact[plan.reg(s) as usize] = true,
            Op::JumpIfFalse(_) => {}
            Op::Lt | Op::Le | Op::Gt | Op::Ge => stack.extend([true; 2]),
            _ => {
                if !stack.pop().unwrap() {
                    mask |= 1u64 << pc;
                }
                stack.extend([matches!(op, Op::Add | Op::Sub | Op::Mul); 2]);
            }
        }
    }
    mask
}

pub(super) fn emit(
    a: &mut Asm,
    source: &Source<'_>,
    plan: &Plan,
    ops: &[Op],
    fallback: usize,
    exit: usize,
    interrupted: usize,
) {
    if plan.regs as usize > GP.len() {
        return;
    }
    let mut bitwise = false;
    for &op in ops {
        match op {
            Op::BitAnd | Op::BitOr | Op::BitXor | Op::Shl | Op::Shr | Op::UShr => bitwise = true,
            Op::Div | Op::Mod => return,
            Op::Const(k) if source.jit_const_num(k).and_then(as_i32).is_none() => return,
            _ => {}
        }
    }
    if !bitwise {
        return;
    }
    let truncated = truncated_results(plan, ops);
    let local = |s| GP[plan.reg(s) as usize];
    for &s in &plan.slots {
        a.bytes(&[0xf2]);
        rr(a, &[0x0f, 0x2c], local(s), plan.reg(s)); // cvttsd2si
        a.bytes(&[0xf2]);
        rr(a, &[0x0f, 0x2a], 0, local(s)); // cvtsi2sd xmm0
        a.bytes(&[0x66, 0x48, 0x0f, 0x7e, 0xc1]); // movq rcx,xmm0
        a.bytes(&[0x49, 0x39, 0x8f]); // bitwise round trip also rejects -0
        a.bytes(&(i32::from(s) * 16 + 8).to_le_bytes());
        a.jcc(0x85, fallback);
    }
    let start = a.label();
    let finish = a.label();
    a.bind(start);
    let mut depth = 0;
    let mut instructions = ops.iter().enumerate();
    while let Some((pc, &op)) = instructions.next() {
        match op {
            Op::LoadLocal(s) => {
                rr(a, &[0x89], local(s), GP[depth]);
                depth += 1;
            }
            Op::StoreLocal(s) => {
                depth -= 1;
                rr(a, &[0x89], GP[depth], local(s));
            }
            Op::Const(k) => {
                let value = as_i32(source.jit_const_num(k).unwrap()).unwrap();
                // Fold a literal RHS into the consuming instruction. All
                // values are already i32 here, so x|0 needs no conversion.
                match ops.get(pc + 1) {
                    Some(Op::BitOr | Op::BitXor) if value == 0 => {
                        instructions.next();
                        continue;
                    }
                    Some(shift @ (Op::Shl | Op::Shr | Op::UShr)) => {
                        let lhs = GP[depth - 1];
                        let count = (value & 31) as u8;
                        if count != 0 {
                            let group = match shift {
                                Op::Shl => 4,
                                Op::Shr => 7,
                                _ => 5,
                            };
                            rr(a, &[0xc1], group, lhs);
                            a.bytes(&[count]);
                        } else if matches!(shift, Op::UShr) && truncated & (1 << (pc + 1)) == 0 {
                            // Only >>> 0 can produce a value above i32::MAX.
                            rr(a, &[0x85], lhs, lhs);
                            a.jcc(0x88, fallback);
                        }
                        instructions.next();
                        continue;
                    }
                    _ => {}
                }
                let dst = GP[depth];
                if dst >= 8 {
                    a.bytes(&[0x41]);
                }
                a.bytes(&[0xb8 + (dst & 7)]);
                a.bytes(&value.to_le_bytes());
                depth += 1;
            }
            Op::UpdateLocal(s, kind) => {
                rr(
                    a,
                    &[0xff],
                    u8::from(matches!(kind, UpdKind::DecDiscard)),
                    local(s),
                );
                a.jcc(0x80, fallback); // jo
            }
            Op::Lt | Op::Le | Op::Gt | Op::Ge => {
                rr(a, &[0x39], GP[1], GP[0]);
                let false_cc = match op {
                    Op::Lt => 0x8d,
                    Op::Le => 0x8f,
                    Op::Gt => 0x8e,
                    _ => 0x8c,
                };
                a.jcc(false_cc, finish);
                depth = 0;
            }
            Op::JumpIfFalse(_) => {}
            _ => {
                depth -= 1;
                let (lhs, rhs) = (GP[depth - 1], GP[depth]);
                match op {
                    Op::Add | Op::Sub => {
                        rr(
                            a,
                            &[if matches!(op, Op::Add) { 0x01 } else { 0x29 }],
                            rhs,
                            lhs,
                        );
                        if truncated & (1 << pc) == 0 {
                            a.jcc(0x80, fallback);
                        }
                    }
                    Op::Mul => {
                        rr(a, &[0x0f, 0xaf], lhs, rhs);
                        a.jcc(0x80, fallback);
                        rr(a, &[0x85], lhs, lhs);
                        a.jcc(0x84, fallback); // result could be -0
                    }
                    Op::BitAnd => rr(a, &[0x21], rhs, lhs),
                    Op::BitOr => rr(a, &[0x09], rhs, lhs),
                    Op::BitXor => rr(a, &[0x31], rhs, lhs),
                    Op::Shl | Op::Shr | Op::UShr => {
                        rr(a, &[0x89], rhs, 1);
                        rr(
                            a,
                            &[0xd3],
                            match op {
                                Op::Shl => 4,
                                Op::Shr => 7,
                                _ => 5,
                            },
                            lhs,
                        );
                        if matches!(op, Op::UShr) && truncated & (1 << pc) == 0 {
                            rr(a, &[0x85], lhs, lhs);
                            a.jcc(0x88, fallback); // unsigned result above i32::MAX
                        }
                    }
                    _ => unreachable!(),
                }
            }
        }
    }
    let bail_interrupt = a.label();
    // rcx is reserved scratch (not in GP); check interrupt_flag on the loop back-edge.
    a.bytes(&[0x49, 0x8b, 0x8c, 0x24]);
    a.bytes(&(crate::jit::JIT_CTX_INTERRUPT_OFF as u32).to_le_bytes());
    a.bytes(&[0x80, 0x39, 0x00]);
    a.jcc(0x85, bail_interrupt);
    a.jmp(start);
    a.bind(bail_interrupt);
    for &s in &plan.slots {
        a.bytes(&[0xf2]);
        rr(a, &[0x0f, 0x2a], plan.reg(s), local(s));
    }
    a.jmp(interrupted);
    a.bind(finish);
    for &s in &plan.slots {
        a.bytes(&[0xf2]);
        rr(a, &[0x0f, 0x2a], plan.reg(s), local(s));
    }
    a.jmp(exit);
}
