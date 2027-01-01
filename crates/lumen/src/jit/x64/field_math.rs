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
                if source.site(i).common_slot().is_some() =>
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
        if super::emit_site_word(a, layout, source.site(pc + 1), Some(recv), miss) {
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

// The comparison in a compound assignment may select the amount to
// add. Both arms must be numeric literals and join at the same store.
// Leave all other branches (including short-circuit effects) alone.
fn conditional_add(source: &Source<'_>, at: usize) -> Option<(u8, u64, u64)> {
    let [op, Op::JumpIfFalse(other), Op::Const(yes), Op::Jump(end), Op::Const(no), Op::AppendProp(..), _, ..] =
        source.jit_ops().get(at..)?
    else {
        return None;
    };
    if *other as usize != at + 4 || *end as usize != at + 5 {
        return None;
    }
    Some((
        condition(*op)?,
        source.jit_const_num(*yes)?,
        source.jit_const_num(*no)?,
    ))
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
        // The two comparison operands become a single RHS. Validate the
        // destination below exactly as for an unconditional addition.
        let i = if depth == 3 && conditional_add(source, i).is_some() {
            depth = 2;
            i + 5
        } else {
            i
        };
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
                let site = source.site(pc);
                if let Some((_, slot)) = site.common_slot() {
                    if super::emit_site_word(a, layout, site, Some(receiver), miss) {
                        let base = slot as usize * layout.entry_size;
                        a.mem(&[0xf6], 0x80, (base + layout.entry_writable) as i32);
                        a.bytes(&[crate::value::PROP_WRITABLE as u8]);
                        a.jcc(0x84, miss);
                        a.mem(&[0x4c, 0x8d], 0x80, (base + layout.entry_value) as i32);
                        expression(a, source, layout, pcs, pc, i, None, miss, true);
                        a.bind(miss);
                        return;
                    }
                    a.bind(miss);
                    return;
                }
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

// The initial snapshot probe left the live entry base in rax and its
// receiver in r10. Reuse that shape proof only for the same receiver
// and a straight-line expression with no calls or local writes.
struct Group {
    max: u32,
    store: Option<u32>,
}

impl Group {
    fn plan(source: &Source<'_>, layout: &JitLayout, pc: usize, end: usize) -> Option<Self> {
        let ops = source.jit_ops();
        let (shapes, _) = source.site(pc).common_slot()?;
        let receiver = match ops[pc] {
            Op::GetProp(..) => ops[pc.checked_sub(2)?],
            op => op,
        };
        let slot = |i: usize| -> Option<u32> {
            match (receiver, ops[i]) {
                (
                    Op::GetPropThis(..) | Op::LoadThis,
                    Op::GetPropThis(..) | Op::SetPropThisDrop(..),
                ) => {}
                (
                    Op::GetPropLocal(a, ..) | Op::LoadLocal(a),
                    Op::GetPropLocal(b, ..) | Op::SetPropLocalDrop(b, ..),
                ) if a == b => {}
                _ => return None,
            }
            let (other, slot) = source.site(i).common_slot()?;
            if shapes != other {
                return None;
            }
            i32::try_from(
                (slot as usize)
                    .checked_mul(layout.entry_size)?
                    .checked_add(layout.entry_accessor.max(layout.entry_value))?,
            )
            .ok()?;
            Some(slot)
        };
        let mut max = None;
        for i in pc + 1..end {
            match ops[i] {
                Op::GetPropThis(..) | Op::GetPropLocal(..) => {
                    max = Some(max.unwrap_or(0u32).max(slot(i)?))
                }
                // The binding probe and object-identity comparison clobber rax.
                Op::LoadName(..) | Op::StrictEq | Op::StrictNotEq => return None,
                _ => {}
            }
        }
        let store = if matches!(
            ops.get(end),
            Some(Op::SetPropThisDrop(..) | Op::SetPropLocalDrop(..))
        ) && end + 1 < ops.len()
            && condition(ops[end - 1]).is_none()
        {
            slot(end)
        } else {
            None
        };
        if let Some(s) = store {
            max = Some(max.unwrap_or(0).max(s));
        }
        Some(Self { max: max?, store })
    }

    fn guard(&self, a: &mut Asm, layout: &JitLayout, miss: usize) {
        a.mem(
            &[0x49, 0x81],
            0xba,
            (layout.obj_from_rc + layout.obj_props + layout.props_entries) as i32,
        );
        a.bytes(&self.max.to_le_bytes());
        a.jcc(0x86, miss);
        a.bytes(&[0x49, 0x89, 0xc1]); // r9 = guarded entries
    }

    fn read(a: &mut Asm, layout: &JitLayout, slot: u32, dst: u8, write: bool, miss: usize) {
        let offset = slot as usize * layout.entry_size;
        let flags = (offset + layout.entry_accessor) as i32;
        a.mem(&[0x41, 0xf6], 0x81, flags);
        a.bytes(&[crate::value::PROP_ACCESSOR as u8]);
        a.jcc(0x85, miss);
        if write {
            a.mem(&[0x41, 0xf6], 0x81, (offset + layout.entry_writable) as i32);
            a.bytes(&[crate::value::PROP_WRITABLE as u8]);
            a.jcc(0x84, miss);
        }
        a.mem(
            &[0xf2, 0x41, 0x0f, 0x10],
            0x81 | dst << 3,
            (offset + layout.entry_value) as i32,
        );
        a.bytes(&[0x66, 0x0f, 0x2e, 0xc0 | dst << 3 | dst]);
        a.jcc(0x8a, miss);
    }
}

// A running total can consume the updated number directly. Require the
// exact base and key, and retain every ordinary bytecode entry for jumps.
fn accumulator(ops: &[Op], read: usize, end: usize) -> Option<u16> {
    let [Op::LoadLocal(sum), field, Op::Add, Op::StoreLocal(dest), _, ..] = &ops[end + 1..] else {
        return None;
    };
    if sum != dest {
        return None;
    }
    let Op::GetProp(key, _) = ops[read] else {
        return None;
    };
    match (ops[read - 2], *field) {
        (Op::LoadThis, Op::GetPropThis(k, _)) if k == key => Some(*sum),
        (Op::LoadLocal(x), Op::GetPropLocal(y, k, _)) if x == y && k == key => Some(*sum),
        _ => None,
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
    let group = Group::plan(source, layout, pc, end);
    if let Some(g) = &group {
        g.guard(a, layout, miss);
    }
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
                if group.is_some() {
                    Group::read(a, layout, site.common_slot().unwrap().1, dst, false, miss);
                } else if site.preferred.is_some() || site.own_pair.is_some() {
                    if !super::emit_site_word(a, layout, site, Some(recv), miss) {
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
            _ if append => {
                let (cc, yes, no) = conditional_add(source, i).unwrap();
                debug_assert_eq!((depth, end), (3, i + 5));
                // xmm1 holds the old field. Compare xmm2 with xmm3 and
                // select the literal bits in a GPR, preserving signed zero.
                a.bytes(&[0x66, 0x0f, 0x2e, 0xd3]);
                a.jcc(0x8a, miss); // unordered
                a.bytes(&[0x48, 0xb8]);
                a.bytes(&yes.to_le_bytes());
                a.bytes(&[0x48, 0xba]);
                a.bytes(&no.to_le_bytes());
                a.bytes(&[0x48, 0x0f, cc - 0x40, 0xd0]); // cmovcc rdx,rax
                a.bytes(&[0x66, 0x48, 0x0f, 0x6e, 0xd2]); // movq xmm2,rdx
                break;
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
    if let Some(slot) = group.and_then(|g| g.store) {
        // A numeric data property can be overwritten without releasing
        // an owner. Leave NaN canonicalization to the ordinary path.
        Group::read(a, layout, slot, 2, true, miss);
        a.bytes(&[0x66, 0x0f, 0x2e, 0xc9]);
        a.jcc(0x8a, miss);
        a.mem(
            &[0xf2, 0x41, 0x0f, 0x11],
            0x89,
            (slot as usize * layout.entry_size + layout.entry_value) as i32,
        );
        a.jmp(pcs[end + 1]);
        return true;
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
        if let Some(slot) = accumulator(ops, pc, end) {
            // The field is committed. A non-number resumes at the next
            // instruction so the update cannot run twice. No JS can run
            // between the store and the read of the identical own field.
            let off = 16 * i32::from(slot);
            a.mem(&[0x41, 0x80], 0xbf, off);
            a.bytes(&[4]);
            a.jcc(0x85, pcs[end + 1]);
            a.mem(&[0xf2, 0x41, 0x0f, 0x10], 0x97, off + 8); // xmm2 = sum
            a.bytes(&[0xf2, 0x0f, 0x58, 0xd1]); // addsd xmm2,xmm1
            a.mem(&[0xf2, 0x41, 0x0f, 0x11], 0x97, off + 8);
            a.jmp(pcs[end + 5]);
            return true;
        }
        a.jmp(pcs[end + 1]);
        return true;
    }
    a.bytes(&[0x41, 0xc6, 0x45, 0, 4, 0xf2, 0x41, 0x0f, 0x11, 0x4d, 8]);
    a.add_sp(16);
    a.jmp(pcs[end]);
    true
}

// A local or this already owns the receiver. There is no need to
// acquire a temporary owner just to release it in UpdateProp. Consume
// an adjacent numeric comparison only when both operands are ordered.
pub(super) fn update(
    a: &mut Asm,
    source: &Source<'_>,
    layout: &JitLayout,
    pcs: &[usize],
    pc: usize,
) {
    use super::UpdKind::*;
    let ops = source.jit_ops();
    let [receiver, Op::UpdateProp(_, _, kind), _, ..] = &ops[pc..] else {
        return;
    };
    let recv = match receiver {
        Op::LoadThis => PropRecv::This,
        Op::LoadLocal(s) => PropRecv::Slot(*s),
        _ => return,
    };
    let site = source.site(pc + 1);
    let Some((_, slot)) = site.common_slot() else {
        return;
    };
    let miss = a.label();
    if !super::emit_site_word(a, layout, site, Some(recv), miss) {
        a.bind(miss);
        return;
    }
    let base = layout.entry_size * slot as usize;
    a.mem(&[0xf6], 0x80, (base + layout.entry_writable) as i32);
    a.bytes(&[crate::value::PROP_WRITABLE as u8]);
    a.jcc(0x84, miss);
    packed(a, 0, miss);
    // No NaN can result from adding or subtracting one here.
    let post = matches!(kind, PostInc | PostDec);
    if post {
        a.bytes(&[0x66, 0x0f, 0x28, 0xd0]);
    }
    a.bytes(&[0xb9, 1, 0, 0, 0, 0xf2, 0x0f, 0x2a, 0xc9]);
    let code = if matches!(kind, PreInc | PostInc | IncDiscard) {
        0x58
    } else {
        0x5c
    };
    a.bytes(&[0xf2, 0x0f, code, 0xc1]);
    a.mem(
        &[0xf2, 0x0f, 0x11],
        0x80,
        (base + layout.entry_value) as i32,
    );
    if !matches!(kind, IncDiscard | DecDiscard) {
        let result = if post { 2 } else { 0 };
        if let [Op::Const(k), op, Op::JumpIfFalse(t), _, ..] = &ops[pc + 2..] {
            if let (Some(bits), Some(cc)) = (source.jit_const_num(*k), condition(*op)) {
                if !f64::from_bits(bits).is_nan() {
                    super::numeric_loop::constant(a, 1, bits);
                    a.bytes(&[0x66, 0x0f, 0x2e, 0xc1 | result << 3]);
                    a.jcc(cc, pcs[pc + 5]);
                    a.jmp(pcs[*t as usize]);
                    a.bind(miss);
                    return;
                }
            }
        }
        a.bytes(&[
            0x41,
            0xc6,
            0x45,
            0,
            4,
            0xf2,
            0x41,
            0x0f,
            0x11,
            0x45 | result << 3,
            8,
        ]);
        a.add_sp(16);
    }
    a.jmp(pcs[pc + 2]);
    a.bind(miss);
}
