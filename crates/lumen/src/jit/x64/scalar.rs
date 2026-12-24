//! Evaluate side-effect-free numeric expressions in volatile XMM registers.
//! Each guard miss resumes at the first opcode with the original stack and
//! locals. Interior bytecode labels retain their normal, unfused entries.
use super::{Asm, Op, Source};
#[path = "scalar/calls.rs"]
pub(super) mod calls;
#[path = "scalar/leaf.rs"]
pub(super) mod leaf;
#[path = "scalar/region.rs"]
pub(super) mod region;
#[path = "scalar/views.rs"]
mod views;

// On a successful straight-line path, track an upper bound on the
// number of magnitude bits of integral Numbers. Zero means unknown. The
// values themselves stay in doubles, preserving signed zero and rounding.
fn integer_width(bits: u64) -> u8 {
    let x = f64::from_bits(bits);
    if x.abs() <= (u32::MAX as f64) && x.trunc() == x {
        32
    } else {
        0
    }
}

fn bitwise(op: Op) -> bool {
    matches!(
        op,
        Op::BitAnd | Op::BitOr | Op::BitXor | Op::Shl | Op::Shr | Op::UShr
    )
}

// Keep object operands as deferred probes. Only plain, initialized
// bindings and unshared numeric views can hit, so there is no observable
// effect until the final store. Never move a probe over a JS call.
fn end(source: &Source<'_>, start: usize, allow_calls: bool, copies: bool) -> Option<usize> {
    let mut depth = 0;
    let mut floor = 0;
    let mut names = Vec::new();
    let mut operators = 0;
    let mut read = None;
    let mut calls = 0;
    let ops = source.jit_ops();
    for pc in start..ops.len().min(start + 32) {
        match ops[pc] {
            Op::Const(k) if source.jit_const_num(k).is_some() => depth += 1,
            Op::LoadLocal(_) => depth += 1,
            Op::LoadName(..) if source.site(pc).cache != 0 => {
                names.push((floor, false));
                floor = depth;
            }
            Op::LoadNameForCall(..) if allow_calls && depth < 2 && source.site(pc).cache != 0 => {
                names.push((floor, true));
                floor = depth;
            }
            Op::CallWithThis(1, _)
                if depth == floor + 1
                    && names.last().is_some_and(|n| n.1)
                    && source.site(pc).cache != 0 =>
            {
                floor = names.pop().unwrap().0;
                calls += 1;
                operators += 1;
            }
            Op::Neg if depth > floor => operators += 1,
            Op::Lt
            | Op::Le
            | Op::Gt
            | Op::Ge
            | Op::EqEq
            | Op::StrictEq
            | Op::NotEq
            | Op::StrictNotEq
                if depth == 2 && names.is_empty() =>
            {
                let branch = pc + 1 + usize::from(matches!(ops.get(pc + 1), Some(Op::Not)));
                if matches!(ops.get(branch), Some(Op::JumpIfFalse(_))) {
                    return Some(branch);
                }
                // A Boolean consumed only by a constant bitwise operation
                // can stay unboxed. Also propagate through a temporary if
                // its very next definition kills it before any effect or
                // possible exit. Other entries use the ordinary templates.
                let (at, temp) = match ops.get(pc + 1..)? {
                    [Op::StoreLocal(dst), Op::LoadLocal(src), ..] if dst == src => {
                        (pc + 3, Some(*dst))
                    }
                    _ => (pc + 1, None),
                };
                if let [Op::Const(k), op, Op::StoreLocal(dst), ..] = ops.get(at..)? {
                    if bitwise(*op)
                        && temp.is_none_or(|s| s == *dst)
                        && source.jit_const_num(*k).is_some()
                    {
                        return Some(at + 2);
                    }
                }
                break;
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
                if depth >= floor + 2 =>
            {
                depth -= 1;
                operators += 1;
            }
            Op::GetElem if names.last().is_some_and(|n| !n.1) && depth == floor + 1 => {
                floor = names.pop().unwrap().0;
                operators += 1;
                if names.is_empty() && depth == 1 && calls == 0 {
                    read = Some(pc);
                }
            }
            Op::GetProp(..) if pc > start && matches!(ops[pc - 1], Op::LoadName(..)) => {
                floor = names.pop()?.0;
                depth += 1;
                operators += 1;
            }
            Op::SetPropDrop(..)
                if names.len() == 1
                    && !names[0].1
                    && floor == 0
                    && depth == 1
                    && calls == 0
                    && source.site(pc).cache != 0 =>
            {
                return Some(pc)
            }
            Op::SetElem | Op::SetElemDrop
                if names.len() == 1 && !names[0].1 && floor == 0 && depth == 2 && calls == 0 =>
            {
                return Some(pc)
            }
            Op::StoreLocal(_) if names.is_empty() && depth == 1 && (copies || operators != 0) => {
                return Some(pc)
            }
            _ => break,
        }
        if depth > 4 {
            break;
        }
    }
    read
}

pub(super) fn owner(a: &mut Asm, binding: usize, borrow: usize, miss: usize) {
    a.bytes(&[0x49, 0xb8]);
    a.bytes(&binding.to_le_bytes());
    a.bytes(&[0x48, 0xb8]);
    a.bytes(&borrow.to_le_bytes());
    a.bytes(&[0xff, 0xd0, 0x48, 0x85, 0xc0]);
    a.jcc(0x84, miss);
    a.bytes(&[0x49, 0x89, 0xc2]);
}

// Reuse the binding, never the field value. Stores can alias other
// receivers, but only replace numbers and cannot change an object binding.
// The numeric call convention takes xmm6 and xmm7 back at each call.
fn field_owner(
    a: &mut Asm,
    roots: &mut [Option<u32>; 2],
    name: u32,
    binding: usize,
    borrow: usize,
    miss: usize,
) {
    if let Some(i) = roots.iter().position(|r| *r == Some(name)) {
        a.bytes(&[0x66, 0x49, 0x0f, 0x7e, 0xc2 | (6 + i as u8) << 3]); // r10 = root
        return;
    }
    owner(a, binding, borrow, miss);
    if let Some(i) = roots.iter().position(Option::is_none) {
        roots[i] = Some(name);
        a.bytes(&[0x66, 0x49, 0x0f, 0x6e, 0xc2 | (6 + i as u8) << 3]);
    }
}

pub(super) fn read(
    a: &mut Asm,
    element_stub: &mut Option<(usize, usize)>,
    reuse: bool,
    dst: u8,
    miss: usize,
) {
    if dst != 0 {
        a.bytes(&[0x0f, 0x28, 0xe0, 0x0f, 0x28, 0xc0 | dst]); // save xmm0 in xmm4
    }
    a.bytes(&[0xe8]);
    let (first, next) = *element_stub.get_or_insert_with(|| (a.label(), a.label()));
    a.rel32(if reuse { next } else { first });
    a.bytes(&[0x85, 0xc0]);
    a.jcc(0x84, miss);
    if dst != 0 {
        a.bytes(&[0x0f, 0x28, 0xc0 | dst << 3, 0x0f, 0x28, 0xc4]);
    }
}

pub(super) fn store(
    a: &mut Asm,
    stores: &mut Option<(usize, usize, usize, usize)>,
    reuse: bool,
    miss: usize,
) {
    let (_, _, first, next) =
        *stores.get_or_insert_with(|| (a.label(), a.label(), a.label(), a.label()));
    a.bytes(&[0x0f, 0x28, 0xd1, 0xe8]); // xmm2 = value, preserve xmm1 for assignment
    a.rel32(if reuse { next } else { first });
    a.bytes(&[0x85, 0xc0]);
    a.jcc(0x84, miss);
}

// Walk just the value expression backwards to find the instruction
// producing the key. The enclosing expression was already validated.
fn store_index(ops: &[Op], start: usize, last: usize) -> Option<usize> {
    if !matches!(ops[last], Op::SetElem | Op::SetElemDrop) {
        return None;
    }
    let mut needed = 1;
    for pos in (start + 1..last).rev() {
        match ops[pos] {
            Op::LoadLocal(_) | Op::Const(_) | Op::LoadName(..) => needed -= 1,
            Op::Neg | Op::GetProp(..) => {}
            // A binary operator or GetElem consumes two inputs.
            _ => needed += 1,
        }
        if needed == 0 {
            return Some(pos - 1);
        }
    }
    None
}

fn immediate(a: &mut Asm, op: Op, bits: u64) {
    let n = crate::eval::to_int32(f64::from_bits(bits));
    match op {
        Op::Shl | Op::Shr | Op::UShr => {
            let shift = (n & 31) as u8;
            if shift == 0 {
                if matches!(op, Op::UShr) {
                    a.bytes(&[0x89, 0xc0]);
                }
            } else {
                let kind = match op {
                    Op::Shl => 0xe0,
                    Op::Shr => 0xf8,
                    _ => 0xe8,
                };
                a.bytes(&[0xc1, kind, shift]);
            }
        }
        Op::BitOr | Op::BitXor if n == 0 => {}
        Op::BitAnd if n == -1 => {}
        _ => {
            a.bytes(&[match op {
                Op::BitAnd => 0x25,
                Op::BitOr => 0x0d,
                Op::BitXor => 0x35,
                _ => unreachable!(),
            }]);
            a.bytes(&n.to_le_bytes());
        }
    }
}

pub(super) fn emit(
    a: &mut Asm,
    source: &Source<'_>,
    pcs: &[usize],
    pc: usize,
    layout: &crate::value::JitLayout,
    leaders: &[bool],
    ilayout: &crate::interpreter::InterpLayout,
    borrow: usize,
    element_stub: &mut Option<(usize, usize)>,
    stores: &mut Option<(usize, usize, usize, usize)>,
    region: Option<&region::Region>,
) -> Option<usize> {
    let ops = source.jit_ops();
    let mut start = pc;
    let mut view = None;
    let mut roots = [None; 2];
    let offsets = super::prop_probe_offsets(layout)?;
    let mut known = region.map(|r| r.views.clone()).unwrap_or_default();
    let mut numeric = region.map(|r| r.numbers.clone()).unwrap_or_default();
    let mut previous = None;
    let mut word = None;
    let mut widths = [0u8; 64];
    let mut stack = [0u8; 4];
    let fallback = a.label();
    // Successful straight-line runs only touch trivial local slots and
    // unshared bytes. A separate entry at every original pc prevents other
    // branches from consuming these proofs. No proof survives a helper.
    while start < pc + 192 && (start == pc || !leaders.get(start).copied().unwrap_or(true)) {
        let Some(mut last) = end(
            source,
            start,
            ilayout.valid
                && ilayout.depth <= i32::MAX as usize
                && ilayout.gc_tick <= i32::MAX as usize,
            region.is_some(),
        ) else {
            break;
        };
        if last + 1 >= pcs.len()
            || (matches!(ops[last], Op::SetPropDrop(..))
                && layout.entry_writable != layout.entry_accessor)
        {
            break;
        }
        if region.is_some()
            && (leaders[start + 1..=last].iter().any(|&v| v)
                || !matches!(
                    ops[last],
                    Op::JumpIfFalse(_) | Op::SetElemDrop | Op::StoreLocal(_)
                ))
        {
            break;
        }
        let miss = if start == pc && region.is_none() {
            fallback
        } else {
            region.map_or(pcs[start], |r| r.exit(a, pcs[start]))
        };
        let mut names = Vec::new();
        let mut depth = 0u8;
        let count = ops[start..last]
            .iter()
            .filter(|o| matches!(o, Op::CallWithThis(..)))
            .count() as u8;
        calls::poll(a, ilayout, count, miss);
        let key_end = store_index(ops, start, last);
        let mut saved = false;
        let mut accumulator = false;
        let mut pos = start;
        while pos <= last {
            match ops[pos] {
                Op::LoadName(name, _) | Op::LoadNameForCall(name, _) => {
                    let mut site = source.site(pos);
                    // A cold reference to the same binding may have no feedback.
                    // A successful guard dominates this use even across branches.
                    site.view = known.kind(name).or(site.view);
                    names.push((name, site))
                }
                Op::CallWithThis(1, _) => {
                    roots = [None; 2];
                    let (name, site) = names.pop().unwrap();
                    let cached = region.is_some_and(|r| r.callee == Some(name));
                    if !cached {
                        owner(a, site.cache, borrow, miss);
                    }

                    if let Some(leaf) = region.filter(|_| cached).and_then(|r| r.inline.as_ref()) {
                        leaf.emit(a, depth - 1, miss);
                    } else {
                        calls::invoke(a, layout, source.site(pos).cache, depth - 1, cached, miss);
                    }
                    stack[depth as usize - 1] = 0;
                    view = None;
                }
                Op::GetProp(..) => {
                    let (name, site) = names.pop().unwrap();
                    field_owner(a, &mut roots, name, site.cache, borrow, miss);
                    view = None;
                    a.bytes(&[0x4d, 0x89, 0xd3]); // r11 = borrowed receiver
                    super::numeric_call::field(
                        a,
                        layout,
                        offsets,
                        source.site(pos).cache,
                        None,
                        depth,
                        miss,
                    );
                    stack[depth as usize] = 0;
                    depth += 1;
                }
                Op::GetElem => {
                    let (name, site) = names.pop().unwrap();
                    let binding = site.cache;
                    let integral = stack[depth as usize - 1] != 0;
                    stack[depth as usize - 1] = 0;
                    let in_rax = std::mem::take(&mut accumulator);
                    if site.view.is_some_and(|kind| {
                        known.access(
                            a,
                            layout,
                            name,
                            binding,
                            kind,
                            borrow,
                            miss,
                            depth - 1,
                            false,
                            if in_rax {
                                views::Key::Accumulator
                            } else if integral {
                                views::Key::Integral
                            } else {
                                views::Key::Number
                            },
                        )
                    }) {
                        use crate::value::TaKind::*;
                        if matches!(site.view, Some(I8 | U8 | U8Clamped | I16 | U16 | I32 | U32)) {
                            stack[depth as usize - 1] = 32;
                        }
                        view = Some(name);
                        pos += 1;
                        continue;
                    }
                    let reuse = view == Some(name);
                    if !reuse {
                        owner(a, binding, borrow, miss);
                        view = Some(name);
                    }
                    read(a, element_stub, reuse, depth - 1, miss);
                }
                Op::Neg => {
                    super::numeric_loop::constant(a, 5, (-0.0f64).to_bits());
                    a.bytes(&[0x66, 0x0f, 0x57, 0xc5 | (depth - 1) << 3]);
                }
                op @ (Op::Lt
                | Op::Le
                | Op::Gt
                | Op::Ge
                | Op::EqEq
                | Op::StrictEq
                | Op::NotEq
                | Op::StrictNotEq) => {
                    if !matches!(ops[last], Op::StoreLocal(_)) {
                        break;
                    }
                    // Ordered comparisons are oriented so unordered is
                    // false. NaN sets both parity and zero on ucomisd.
                    let swap = matches!(op, Op::Lt | Op::Le);
                    a.bytes(&[0x31, 0xc0, 0x66, 0x0f, 0x2e, if swap { 0xc8 } else { 0xc1 }]);
                    match op {
                        Op::Lt | Op::Gt => a.bytes(&[0x0f, 0x97, 0xc0]),
                        Op::Le | Op::Ge => a.bytes(&[0x0f, 0x93, 0xc0]),
                        _ => {
                            a.bytes(&[0x0f, 0x94, 0xc0, 0x0f, 0x9b, 0xc1, 0x20, 0xc8]);
                            if matches!(op, Op::NotEq | Op::StrictNotEq) {
                                a.bytes(&[0x34, 1]);
                            }
                        }
                    }
                    let Op::Const(k) = ops[last - 2] else {
                        unreachable!()
                    };
                    let consumer = ops[last - 1];
                    immediate(a, consumer, source.jit_const_num(k).unwrap());
                    a.bytes(&[0xf2]);
                    if matches!(consumer, Op::UShr) {
                        a.bytes(&[0x48]);
                    }
                    a.bytes(&[0x0f, 0x2a, 0xc0]);
                    stack[0] = 32;
                    break;
                }
                Op::StoreLocal(_) | Op::SetElem | Op::SetElemDrop | Op::SetPropDrop(..) => break,
                Op::LoadLocal(slot) => {
                    stack[depth as usize] = widths.get(slot as usize).copied().unwrap_or(0);
                    let off = i32::from(slot) * 16;
                    if !numeric.contains(&slot) {
                        numeric.push(slot);
                        a.mem(&[0x41, 0x80], 0xbf, off);
                        a.bytes(&[4]);
                        a.jcc(0x85, miss);
                    }
                    // StoreLocal leaves its unboxed result in xmm0. Only
                    // forward on immediate fallthrough with no other entry.
                    // Deferred names have emitted no instructions yet. The
                    // GC poll for a call can clobber eax, so never forward
                    // an integer key across a call boundary.
                    let forwarded =
                        previous == Some(slot) && pos == start + names.len() && depth == 0;
                    if !forwarded {
                        if let Some(reg) = region.and_then(|r| r.register(slot)) {
                            a.bytes(&[0x41, 0x0f, 0x28, 0xc0 | depth << 3 | reg]);
                        } else {
                            a.mem(&[0xf2, 0x41, 0x0f, 0x10], 0x87 | depth << 3, off + 8);
                        }
                    }
                    if forwarded
                        && count == 0
                        && matches!(ops[pos + 1], Op::GetElem)
                        && names.last().is_some_and(|(n, site)| {
                            site.view.is_some_and(|k| known.ready(*n, k, false))
                        })
                    {
                        if let Some(unsigned) = word {
                            if unsigned {
                                a.bytes(&[0x89, 0xc0]);
                            } else {
                                a.bytes(&[0x48, 0x98]);
                            }
                            accumulator = true;
                        }
                    }
                    depth += 1;
                }
                Op::Const(k) => {
                    let mut bits = source.jit_const_num(k).unwrap();
                    if matches!(ops[pos + 1], Op::Neg) {
                        bits ^= 1u64 << 63;
                        pos += 1;
                    }
                    // An exact integer base plus a small displacement can be
                    // formed directly in rax. No signed 64-bit wrap or double
                    // rounding is possible under these bounds. A first probe
                    // would overwrite rax, so only use a live descriptor.
                    let offset = f64::from_bits(bits);
                    if depth != 0
                        && (1..=52).contains(&stack[depth as usize - 1])
                        && matches!(ops[pos + 1], Op::Add | Op::Sub)
                        && matches!(ops.get(pos + 2), Some(Op::GetElem))
                        && offset == offset as i32 as f64
                        && names.last().is_some_and(|(name, site)| {
                            site.view.is_some_and(|k| known.ready(*name, k, false))
                        })
                    {
                        a.bytes(&[0xf2, 0x48, 0x0f, 0x2c, 0xc0 | (depth - 1)]);
                        a.bytes(&[
                            0x48,
                            if matches!(ops[pos + 1], Op::Add) {
                                0x05
                            } else {
                                0x2d
                            },
                        ]);
                        a.bytes(&(offset as i32).to_le_bytes());
                        accumulator = true;
                        pos += 1;
                    } else if depth != 0 && bitwise(ops[pos + 1]) {
                        // The rhs is already a Number. Convert once at compile
                        // time and retain the normal large-value exit for lhs.
                        let dst = depth - 1;
                        a.bytes(&[0xf2, 0x48, 0x0f, 0x2c, 0xc0 | dst]);
                        if stack[dst as usize] == 0 {
                            a.bytes(&[0x48, 0x83, 0xf8, 1]);
                            a.jcc(0x80, miss);
                        }
                        stack[dst as usize] = 32;
                        pos += 1;
                        let op = ops[pos];
                        immediate(a, op, bits);
                        let store = key_end == Some(pos);
                        let direct = (store || matches!(ops[pos + 1], Op::GetElem))
                            && names.last().is_some_and(|(name, site)| {
                                site.view
                                    .is_some_and(|kind| known.ready(*name, kind, store))
                            });
                        if direct {
                            if !matches!(op, Op::UShr) {
                                a.bytes(&[0x48, 0x98]);
                            } // cdqe
                            if store {
                                // rdi is untouched by named probes, arithmetic
                                // and element leaves. A store RHS cannot call.
                                a.bytes(&[0x48, 0x89, 0xc7]);
                                saved = true;
                            } else {
                                accumulator = true;
                            }
                        } else if matches!(op, Op::UShr) {
                            a.bytes(&[0xf2, 0x48, 0x0f, 0x2a, 0xc0 | dst << 3]);
                        } else {
                            a.bytes(&[0xf2, 0x0f, 0x2a, 0xc0 | dst << 3]);
                        }
                    } else {
                        stack[depth as usize] = integer_width(bits);
                        super::numeric_loop::constant(a, depth, bits);
                        depth += 1;
                    }
                }
                op if bitwise(op) => {
                    depth -= 1;
                    stack[depth as usize - 1] = 32;
                    a.checked_bitop(&op, depth - 1, depth, depth - 1, miss);
                }
                op => {
                    let opcode = match op {
                        Op::Add => 0x58,
                        Op::Sub => 0x5c,
                        Op::Mul => 0x59,
                        Op::Div => 0x5e,
                        _ => unreachable!(),
                    };
                    depth -= 1;
                    let lhs = stack[depth as usize - 1];
                    let rhs = stack[depth as usize];
                    stack[depth as usize - 1] = if lhs != 0
                        && rhs != 0
                        && lhs.max(rhs) < 53
                        && matches!(op, Op::Add | Op::Sub)
                    {
                        lhs.max(rhs) + 1
                    } else {
                        0
                    };
                    a.bytes(&[0xf2, 0x0f, opcode, 0xc0 | (depth - 1) << 3 | depth]);
                }
            }
            pos += 1;
        }
        word = None;
        if let Op::StoreLocal(slot) = ops[last] {
            if bitwise(ops[last - 1]) {
                // All bitwise emitters leave the low 32 bits in eax. Fold
                // successive infallible updates of that same local before
                // materializing it. A guard on the old owner still resumes
                // at the original expression, with no intermediate writes.
                let first = last;
                while let Some([Op::LoadLocal(input), Op::Const(k), op, Op::StoreLocal(dst)]) =
                    ops.get(last + 1..last + 5)
                {
                    if *input != slot
                        || *dst != slot
                        || !bitwise(*op)
                        || last + 5 >= pcs.len()
                        || leaders[last + 1..last + 5].iter().any(|&b| b)
                    {
                        break;
                    }
                    let Some(bits) = source.jit_const_num(*k) else {
                        break;
                    };
                    immediate(a, *op, bits);
                    last += 4;
                }
                let unsigned = matches!(ops[last - 1], Op::UShr);
                if first != last {
                    a.bytes(&[0xf2]);
                    if unsigned {
                        a.bytes(&[0x48]);
                    }
                    a.bytes(&[0x0f, 0x2a, 0xc0]);
                }
                word = Some(unsigned);
            }
        }
        match ops[last] {
            Op::JumpIfFalse(target) => {
                let dest =
                    region.map_or(pcs[target as usize], |r| r.target(a, target as usize, pcs));
                calls::commit(a, ilayout, count);
                if matches!(ops[last - 1], Op::Not) {
                    let next = a.label();
                    super::numeric_call::branches::branch(a, ops[last - 2], 2, next);
                    a.jmp(dest);
                    a.bind(next);
                } else {
                    super::numeric_call::branches::branch(a, ops[last - 1], 2, dest);
                }
            }
            Op::StoreLocal(slot) => {
                if let Some(width) = widths.get_mut(slot as usize) {
                    *width = stack[0];
                }
                let off = i32::from(slot) * 16;
                if !numeric.contains(&slot) {
                    numeric.push(slot);
                    a.mem(&[0x41, 0x80], 0xbf, off);
                    a.bytes(&[5]);
                    a.jcc(0x83, miss); // old local needs drop
                    a.mem(&[0x49, 0xc7], 0x87, off);
                    a.bytes(&4u32.to_le_bytes());
                }
                if let Some(reg) = region.and_then(|r| r.register(slot)) {
                    a.bytes(&[0x44, 0x0f, 0x28, 0xc0 | reg << 3]);
                } else {
                    a.mem(&[0xf2, 0x41, 0x0f, 0x11], 0x87, off + 8);
                }
                calls::commit(a, ilayout, count);
            }
            Op::GetElem => {
                a.bytes(&[0xb8, 4, 0, 0, 0, 0x66, 0x48, 0x0f, 0x7e, 0xc2]);
                a.store_pair_r13(0);
                a.add_sp(16);
            }
            Op::SetPropDrop(..) => {
                let (name, site) = names.pop().unwrap();
                field_owner(a, &mut roots, name, site.cache, borrow, miss);
                view = None;
                super::numeric_store::destination(
                    a,
                    layout,
                    offsets,
                    source.site(last).cache,
                    miss,
                );
                super::array_loop::canonicalize(a, 0);
                a.mem(&[0x49, 0x89], 0x90, offsets[9]);
            }
            Op::SetElem | Op::SetElemDrop => {
                let (name, site) = names.pop().unwrap();
                let binding = site.cache;
                if site.view.is_some_and(|kind| {
                    known.access(
                        a,
                        layout,
                        name,
                        binding,
                        kind,
                        borrow,
                        miss,
                        0,
                        true,
                        if saved {
                            views::Key::Saved
                        } else if stack[0] != 0 {
                            views::Key::Integral
                        } else {
                            views::Key::Number
                        },
                    )
                }) {
                    view = Some(name);
                } else {
                    let reuse = view == Some(name);
                    if !reuse {
                        owner(a, binding, borrow, miss);
                        view = Some(name);
                    }
                    store(a, stores, reuse, miss);
                }
                if matches!(ops[last], Op::SetElem) {
                    a.bytes(&[0xb8, 4, 0, 0, 0, 0x66, 0x48, 0x0f, 0x7e, 0xca]);
                    a.store_pair_r13(0);
                    a.add_sp(16);
                }
            }
            _ => unreachable!(),
        }
        previous = if let Op::StoreLocal(slot) = ops[last] {
            Some(slot)
        } else {
            None
        };
        start = last + 1;
        if !matches!(
            ops[last],
            Op::StoreLocal(_)
                | Op::SetElemDrop
                | Op::SetPropDrop(..)
                | Op::JumpIfFalse(_)
                | Op::GetElem
        ) {
            break;
        }
    }
    if start != pc && region.is_none() {
        a.jmp(pcs[start]);
    }
    a.bind(fallback);
    (start != pc).then_some(start)
}

#[cfg(test)]
mod tests {
    use crate::{bytecode::Tier, Completion, Engine};

    #[test]
    fn scalar_exits_preserve_owners_and_evaluation_order() {
        let source = r#"
            var storage = new Int32Array(16);
            function write(i, x) { return storage[(i + 1) & 15] = (x * 2 + 1) >>> 0; }
            function read(i) { return storage[(i + 1) & 15]; }
            function arithmetic(x,y) { var v = (x * 2 + y) >> 3; return v; }
            function check(ok) { if (!ok) throw Error("expression"); }
            for (var i=0; i<200; ++i) {
                check(write(i,i) === 2*i+1 && read(i) === 2*i+1);
                check(arithmetic(i,i) === Math.floor(3*i/8));
            }
            check(arithmetic(2**64,1) === 0);
            check(arithmetic(0,"128") === 16);
            var before = storage, events = "";
            var key = { valueOf() { events += "k"; storage = []; return 2; } };
            var rhs = { valueOf() { events += "v"; return -1; } };
            check(write(key,rhs) === 4294967295 && before[3] === -1 && !storage.length);
            check(events === "kv");
            storage = new Proxy({}, {
                get(o,k) { events += "r"+k; return 12; },
                set(o,k,x) { events += "s"+k+x; return true; }
            });
            check(read(1) === 12 && write(2,3) === 7);
            check(events === "kvr2s37");
            var thrown;
            try { write(Symbol(),rhs); } catch(e) { thrown = e instanceof TypeError; }
            check(thrown && events === "kvr2s37");
            // Keep operands live across multiple dependent typed reads.
            var mem = new Float64Array([2,4,6,8]);
            var map = new Uint32Array([3,2,1,0]);
            function mix(i,x) {
                var a = -x + (mem[map[i]] - (mem[i] * -2));
                return a;
            }
            function copy(i, x) { return mem[map[i]] = -mem[i] + x; }
            for (var i=0;i<512;i++) {
                var k=i&3;
                check(mix(k,i)===-i+(8-2*k)+4*(k+1));
                check(copy(k,10)===8-2*k);
            }
            check(Number.isNaN(mix(4,1)));
            check(copy(0,2)===0);
            check(copy(3,-0)===0 && Object.is(mem[0],-0));
            var log="", old=mem;
            map = new Proxy({}, { get(o,k){ log+="g"+k; mem=[11,22]; return 2; } });
            check(copy(0,4)===-7 && old[2]===-7 && log==="g0");
            mem=old;
            map = [1];
            var value={ valueOf(){ log+="x"; mem=null; return 9; } };
            check(copy(0,value)===9 && old[1]===9 && log==="g0x");
            var bytes = new Uint8Array(32);
            function sequence(i, j, x) {
                var prev=bytes[i];
                bytes[i]=prev+1;
                bytes[i+1]=bytes[i]+x;
                var next=bytes[j]+bytes[i];
                return next;
            }
            function assert(v){ if(!v) throw Error("replay"); }
            for(var i=0;i<300;++i){
                bytes[0]=i;
                assert(sequence(0,1,7)===((i+1)&255)+((i+8)&255));
            }
            bytes[0]=5;
            assert(Number.isNaN(sequence(0,32,7)) && bytes[0]===6 && bytes[1]===13);
            var first=bytes;
            var count=0;
            var operand={valueOf(){++count; bytes=new Uint8Array([10,20]); return 8;}};
            assert(sequence(0,1,operand)===30 && first[0]===7 && first[1]===15 && count===1);
            var fail={valueOf(){++count; throw 17;}};
            try {sequence(0,1,fail);} catch(e){assert(e===17);}
            assert(count===2 && bytes[0]===11 && bytes[1]===20);
            true
        "#;
        for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(0);
            match engine.eval(source, false).unwrap() {
                Completion::Value(v) => assert_eq!(v, "true", "{tier:?}"),
                Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
            }
        }
    }

    #[test]
    fn comparison_coercion_preserves_nan_and_live_booleans() {
        let source = r#"
            function convert(x,y){
                var a=x<y;
                a=a<<31;
                var b=(x===y)^1;
                var c=x!=y;
                c=c&7;
                var d=x>=y;
                var e=d|4;
                return [a,b,c,d,e,typeof d].join(',');
            }
            for(var i=0;i<400;++i)convert(i,99);
            var v=[-0,0,1.5,Infinity,NaN,'2',true,null],log=[];
            for(var x of v)for(var y of v)log.push(convert(x,y));
            log.push(convert({valueOf(){log.push("value");return 2;}},3));
            try{convert({valueOf(){throw 19;}},1);}catch(e){log.push(e);}
            log.join('|')
        "#;
        let run = |tier| {
            let mut e = Engine::new();
            e.set_tier(tier);
            e.set_tier_threshold(8);
            match e.eval(source, false).unwrap() {
                Completion::Value(v) => v,
                Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
            }
        };
        let expected = run(Tier::Interp);
        assert!(expected.ends_with("boolean|19"));
        assert_eq!(run(Tier::Jit), expected);
    }

    #[test]
    fn word_forwarding_reconstructs_indices_on_failed_access() {
        let source = r#"
            var a=new Int32Array([0,1,2,3,4,5,6,7]);
            function probe(i,seed){
                var v=a[0];
                seed=(i+v)|0;
                seed=seed<<2;
                seed=seed>>1;
                seed=seed>>>0;
                var x=a[seed];
                seed=seed^2;
                seed=seed>>1;
                var y=a[seed];
                return [x,y,seed].join(',');
            }
            for(var i=0;i<500;++i)probe(i&3,0);
            var log=[];
            for(var n of [-1,0,3,4,5,NaN,2147483647,2**65,'2']){
                log.push(probe(n,{}),probe(n,1));
            }
            a=new Proxy(a,{get(t,k){log.push(k);return t[k];}});
            log.push(probe(-1,3));
            log.join('|')
        "#;
        let run = |tier| {
            let mut e = Engine::new();
            e.set_tier(tier);
            e.set_tier_threshold(8);
            match e.eval(source, false).unwrap() {
                Completion::Value(v) => v,
                Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
            }
        };
        assert_eq!(run(Tier::Jit), run(Tier::Interp));
    }
}

#[test]
fn named_fields_and_element_runs_exit_at_the_failing_expression() {
    use crate::{bytecode::Tier, Completion, Engine};
    let script = r#"
        let a = new Float32Array(4), p = {x:1,y:2}, t = {x:3,y:4};
        function copy(i) {
            p.x = p.x * 2 + t.x;
            p.y = p.y + t.x;
            a[i] = p.x;
            a[i+1] = p.y;
            return pair(a[i], a[i+1]);
        }
        function pair(x,y){ return x + "," + y; }
        for (let j=0; j<400; j++) {
            p.x=1; p.y=2;
            if (copy(1)!=="5,5") throw "warm";
        }
        t = p;
        if (copy(0)!=="15,20") throw "alias";
        const old = a;
        let reads = 0;
        Object.defineProperty(p,"y",{
            get(){ reads++; a = new Float32Array([11,12]); return 7; },
            set(v){ if (v!==52) throw v; }
        });
        if (copy(0)!=="11,12" || reads!==2 || old[1]!==20) throw "rebind";
        let log = [];
        p = {x:1,y:2}; t = {x:3};
        a = new Proxy({}, {
            set(o,k,v){ log.push(k,v); o[k]=v; return true; },
            get(o,k){ log.push(k); return o[k]; }
        });
        copy(2);
        log.join()
    "#;
    for tier in [Tier::Interp, Tier::Jit] {
        let mut e = Engine::new();
        e.set_tier(tier);
        e.set_tier_threshold(8);
        match e.eval(script, false).unwrap() {
            Completion::Value(v) => assert_eq!(v, "2,5,3,5,2,3"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}
