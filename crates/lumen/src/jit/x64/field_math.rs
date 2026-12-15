//! Straight-line numeric consumers of a borrowed property. Leave the JS
//! stack and all local and heap owners untouched until the result. An
//! unsupported tag, conversion, or getter retries the original property.
use super::{Asm, Op, PropRecv, Source};
use crate::value::JitLayout;

fn condition(op: Op) -> Option<u8> {
    Some(match op {
        Op::EqEq | Op::StrictEq => 0x84,
        Op::NotEq | Op::StrictNotEq => 0x85,
        Op::Lt => 0x82,
        Op::Le => 0x86,
        Op::Gt => 0x87,
        Op::Ge => 0x83,
        _ => return None,
    })
}

// Follow unconditional return jumps out of inline frames only. Bound
// this walk so even a backedge cycle cannot affect compilation time.
fn branch(ops: &[Op], mut pc: usize) -> Option<(usize, usize)> {
    for _ in 0..5 {
        match *ops.get(pc)? {
            Op::Jump(t) if t as usize > pc => pc = t as usize,
            Op::JumpIfFalse(t) if pc + 1 < ops.len() => return Some((pc + 1, t as usize)),
            _ => return None,
        }
    }
    None
}

fn packed(a: &mut Asm, reg: u8, miss: usize) {
    // NaN-boxed tags and all numeric NaNs retry in the ordinary templates.
    a.bytes(&[
        0x66,
        0x48,
        0x0f,
        0x6e,
        0xc2 | reg << 3,
        0x66,
        0x0f,
        0x2e,
        0xc0 | reg << 3 | reg,
    ]);
    a.jcc(0x8a, miss);
}

pub(super) fn emit(
    a: &mut Asm,
    source: &Source<'_>,
    layout: &JitLayout,
    pcs: &[usize],
    pc: usize,
    name_probe: Option<usize>,
    miss: usize,
) -> bool {
    let ops = source.jit_ops();
    // xmm0 belongs to the numeric binding probe. xmm1..5 hold
    // the expression stack on both SysV and Win64.
    let mut depth = 1u8;
    let mut end = pc + 1;
    for i in (pc + 1..ops.len().saturating_sub(1)).take(24) {
        match ops[i] {
            Op::LoadLocal(_) => depth += 1,
            Op::Const(k) if source.jit_const_num(k).is_some() => depth += 1,
            Op::LoadName(..) if name_probe.is_some() => depth += 1,
            Op::GetPropThis(..) | Op::GetPropLocal(..)
                if source.site(i).preferred.is_some_and(|s| s.depth == 0) =>
            {
                depth += 1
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
                depth -= 1;
                if depth == 1 {
                    end = i + 1;
                }
            }
            op if depth == 2 && condition(op).is_some() => {
                end = i + 1;
                break;
            }
            _ => break,
        }
        if depth > 5 {
            break;
        }
    }
    if end == pc + 1 {
        return false;
    }
    // A strict comparison between two fields often compares object
    // identities. The packed pointer is already unique and the receivers
    // keep both values alive through the comparison.
    if let [other @ (Op::GetPropThis(..) | Op::GetPropLocal(..)), op @ (Op::StrictEq | Op::StrictNotEq), Op::JumpIfFalse(t), _, ..] =
        &ops[pc + 1..]
    {
        let numeric = a.label();
        a.bytes(&[0x48, 0x89, 0xd0, 0x48, 0xc1, 0xe8, 48, 0x3d]);
        a.bytes(&((crate::value::PACK_OBJ >> 48) as u32).to_le_bytes());
        a.jcc(0x85, numeric);
        a.bytes(&[0x49, 0x89, 0xd0]); // r8=borrowed object word
        let recv = if let Op::GetPropLocal(s, ..) = other {
            PropRecv::Slot(*s)
        } else {
            PropRecv::This
        };
        if super::emit_prop_word(
            a,
            layout,
            source.site(pc + 1).preferred.unwrap(),
            Some(recv),
            miss,
        ) {
            a.bytes(&[0x49, 0x39, 0xd0]);
            a.jcc(
                if matches!(op, Op::StrictEq) {
                    0x85
                } else {
                    0x84
                },
                pcs[*t as usize],
            );
            a.jmp(pcs[pc + 4]);
        } else {
            a.jmp(miss);
        }
        a.bind(numeric);
    }
    expression(a, source, layout, pcs, pc, end, name_probe, miss, false)
}

// Lower an unused compound assignment as a single checked read/modify/write.
// Only pure numeric RHS instructions can run while r8 holds the destination.
// If any guard fails the original receiver and both operands are evaluated
// normally, with no writes or observable reads to replay.
pub(super) fn compound(
    a: &mut Asm,
    source: &Source<'_>,
    layout: &JitLayout,
    pcs: &[usize],
    start: usize,
) {
    let ops = source.jit_ops();
    let [receiver, Op::Dup, Op::GetProp(key, _), ..] = &ops[start..] else {
        return;
    };
    let receiver = match receiver {
        Op::LoadThis => PropRecv::This,
        Op::LoadLocal(s) => PropRecv::Slot(*s),
        _ => return,
    };
    let Some(offsets) = super::prop_probe_offsets(layout) else {
        return;
    };
    let pc = start + 2;
    let mut depth = 1;
    for i in (pc + 1..ops.len().saturating_sub(1)).take(24) {
        match ops[i] {
            Op::LoadLocal(_) => depth += 1,
            Op::Const(k) if source.jit_const_num(k).is_some() => depth += 1,
            Op::GetPropThis(..) | Op::GetPropLocal(..) if source.site(i).cache != 0 => depth += 1,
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
            Op::AppendProp(k, _) | Op::SetPropDrop(k, _)
                if k == *key
                    && source.site(i).cache != 0
                    && depth
                        == if matches!(ops[i], Op::AppendProp(..)) {
                            2
                        } else {
                            1
                        } =>
            {
                let miss = a.label();
                super::emit_prop_receiver(a, receiver, miss);
                a.bytes(&[0x4d, 0x89, 0xd3]); // r11 = receiver
                super::numeric_call::own_entry(
                    a,
                    layout,
                    offsets,
                    source.site(pc).cache,
                    None,
                    miss,
                );
                a.mem(&[0xf6], 0x80, offsets[8]);
                a.bytes(&[crate::value::PROP_WRITABLE as u8]);
                a.jcc(0x84, miss);
                a.mem(&[0x4c, 0x8d], 0x80, offsets[9]); // r8 = writable packed field
                a.bytes(&[0x49, 0x8b, 0x10]); // rdx = original value
                expression(a, source, layout, pcs, pc, i, None, miss, true);
                a.bind(miss);
                return;
            }
            _ => return,
        }
        if depth > 5 {
            return;
        }
    }
}

fn expression(
    a: &mut Asm,
    source: &Source<'_>,
    layout: &JitLayout,
    pcs: &[usize],
    pc: usize,
    end: usize,
    name_probe: Option<usize>,
    miss: usize,
    append: bool,
) -> bool {
    let ops = source.jit_ops();
    packed(a, 1, miss);
    let mut depth = 1;
    for i in pc + 1..end {
        let dst = depth + 1;
        let op = ops[i];
        match op {
            Op::LoadLocal(s) => {
                let off = 16 * i32::from(s);
                a.mem(&[0x41, 0x80], 0xbf, off);
                a.bytes(&[4]);
                a.jcc(0x85, miss);
                a.mem(&[0xf2, 0x41, 0x0f, 0x10], 0x87 | dst << 3, off + 8);
                depth = dst;
            }
            Op::Const(k) => {
                super::numeric_loop::constant(a, dst, source.jit_const_num(k).unwrap());
                depth = dst;
            }
            Op::LoadName(..) => {
                // The write probe returns the address of a mutable
                // numeric binding. Immutable names take the checked path.
                a.bytes(&[0x49, 0xb8]);
                a.bytes(&source.site(i).cache.to_le_bytes());
                a.bytes(&[0x48, 0xb8]);
                a.bytes(&name_probe.unwrap().to_le_bytes());
                a.bytes(&[0xff, 0xd0, 0x48, 0x85, 0xc0]);
                a.jcc(0x84, miss);
                a.bytes(&[0xf2, 0x0f, 0x10, dst << 3]);
                depth = dst;
            }
            Op::GetPropThis(..) | Op::GetPropLocal(..) => {
                let recv = if let Op::GetPropLocal(s, ..) = op {
                    PropRecv::Slot(s)
                } else {
                    PropRecv::This
                };
                let site = source.site(i);
                if let Some(st) = site.preferred {
                    if !super::emit_prop_word(a, layout, st, Some(recv), miss) {
                        a.jmp(miss);
                        return true;
                    }
                    packed(a, dst, miss);
                } else {
                    // A cold RHS can warm its own data cache independently
                    // of the destination. The probe preserves r8.
                    super::emit_prop_receiver(a, recv, miss);
                    a.bytes(&[0x4d, 0x89, 0xd3]);
                    super::numeric_call::field(
                        a,
                        layout,
                        super::prop_probe_offsets(layout).unwrap(),
                        site.cache,
                        None,
                        dst,
                        miss,
                    );
                }
                depth = dst;
            }
            Op::Add | Op::Sub | Op::Mul | Op::Div => {
                let code = match op {
                    Op::Add => 0x58,
                    Op::Sub => 0x5c,
                    Op::Mul => 0x59,
                    _ => 0x5e,
                };
                a.bytes(&[0xf2, 0x0f, code, 0xc0 | (depth - 1) << 3 | depth]);
                depth -= 1;
            }
            Op::BitAnd | Op::BitOr | Op::BitXor | Op::Shl | Op::Shr | Op::UShr => {
                // All overflows, infinities and NaNs can still retry
                // without replaying observable operations.
                for (dst, src) in [(0, depth - 1), (1, depth)] {
                    a.bytes(&[0xf2, 0x48, 0x0f, 0x2c, 0xc0 | dst << 3 | src]);
                    a.bytes(&[0x48, 0x89, 0xc2 | dst << 3, 0x48, 0xf7, 0xda]); // neg rdx overflows only at i64::MIN
                    a.jcc(0x80, miss);
                }
                depth -= 1;
                a.bitop_result(&op, depth);
            }
            _ => {
                let cc = condition(op).unwrap();
                a.bytes(&[0x66, 0x0f, 0x2e, 0xca]);
                a.jcc(0x8a, miss);
                if let Some((yes, no)) = branch(ops, end) {
                    a.jcc(cc, pcs[yes]);
                    a.jmp(pcs[no]);
                    return true;
                }
                if let [Op::JumpIfTruePeek(t), Op::Pop, _, ..] = &ops[end..] {
                    if let Some((yes, _)) = branch(ops, *t as usize) {
                        a.jcc(cc, pcs[yes]);
                        a.jmp(pcs[end + 2]);
                        return true;
                    }
                }
                a.bytes(&[
                    0x0f,
                    cc + 0x10,
                    0xc0,
                    0x0f,
                    0xb6,
                    0xc0,
                    0xc1,
                    0xe0,
                    8,
                    0x83,
                    0xc8,
                    3,
                    0x31,
                    0xd2,
                ]);
                a.store_pair_r13(0);
                a.add_sp(16);
                a.jmp(pcs[end]);
                return true;
            }
        }
    }
    if append {
        // AppendProp includes addition. With an explicit store the
        // preceding numeric expression already holds the final result.
        if matches!(ops[end], Op::AppendProp(..)) {
            a.bytes(&[0xf2, 0x0f, 0x58, 0xca]);
        }
        a.bytes(&[0x66, 0x0f, 0x2e, 0xc9]);
        a.jcc(0x8a, miss); // canonicalize NaN on the generic path
        a.bytes(&[0xf2, 0x41, 0x0f, 0x11, 0x08]); // movsd [r8],xmm1
        a.jmp(pcs[end + 1]);
        return true;
    }
    a.bytes(&[0x41, 0xc6, 0x45, 0, 4, 0xf2, 0x41, 0x0f, 0x11, 0x4d, 8]);
    a.add_sp(16);
    a.jmp(pcs[end]);
    true
}
