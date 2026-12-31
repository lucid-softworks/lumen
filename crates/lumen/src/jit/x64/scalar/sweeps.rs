//! Branchless lowering of post-tested sweeps over guarded views. Only the
//! induction variable survives a backedge. Scratch locals must be defined
//! before use on every path, and the sole exit returns undefined. This lets
//! us leave their old (non-owning) values in the frame even at a poll.
//! One store, last in program order, so overlapping views are legal.
use super::super::super::numeric_loop::{arithmetic, constant, xmm};
use super::{calls, Asm, InterpLayout, Op, Region, Source};
use crate::value::TaKind;

struct Plan {
    code: Vec<u8>,
    calls: u8,
    locals: Vec<(u16, u8)>,
    min: i32,
    max: [i32; 3],
    output: usize,
}

fn lower(
    source: &Source<'_>,
    region: &Region,
    body: &[Op],
    head: usize,
    i: &u16,
    bound: &u16,
    params: usize,
    float: bool,
    packed: bool,
) -> Option<Plan> {
    use Op::*;
    let views = region.views.entries();
    let prefix = if packed { 0x66 } else { 0xf2 };
    let splat = |a: &mut Asm, dst, bits| {
        constant(a, dst, bits);
        if packed && bits != 0 {
            xmm(a, 0x66, 0x14, dst, dst);
        }
    };
    let mut read = [false; 3];
    let mut min = 0;
    let mut max = [0; 3];
    let mut output = None;
    // XMM0..3 operand stack, XMM4..14 scratch locals. For integer
    // expressions track an upper bound on the number of magnitude bits.
    // 31 denotes an exact signed i32 including its negative endpoint.
    let mut locals = Vec::<(u16, u8)>::new();
    let mut stack = Vec::<u8>::new();
    let mut code = Asm::new();
    let b = &mut code;
    let mut pc = 0;
    let mut calls = 0;
    let literal = |k| {
        let bits = source.jit_const_num(k)?;
        let x = f64::from_bits(bits);
        if float {
            Some(bits)
        } else if x == x as i32 as f64 {
            Some(x as i32 as u32 as u64)
        } else {
            None
        }
    };
    while pc < body.len() {
        let op = body[pc];
        pc += 1;
        let depth = stack.len() as u8;
        let lookup = |slot| {
            locals
                .iter()
                .position(|v| v.0 == slot)
                .map(|id| (4 + id as u8, locals[id].1))
        };
        match op {
            LoadName(name, _) => {
                let id = views.iter().position(|v| v.0 == name)?;
                let kind = views[id].1;
                if !matches!(body.get(pc),Some(LoadLocal(s)) if s==i) {
                    return None;
                }
                pc += 1;
                let offset = match body.get(pc..)? {
                    [Const(n), dir @ (Add | Sub), GetElem, ..] => {
                        let x = f64::from_bits(source.jit_const_num(*n)?);
                        if x as u16 as f64 != x {
                            return None;
                        }
                        pc += 3;
                        if matches!(dir, Sub) {
                            -(x as i32)
                        } else {
                            x as i32
                        }
                    }
                    [GetElem, ..] => {
                        pc += 1;
                        0
                    }
                    _ if output.is_none() && depth == 0 => {
                        output = Some(id);
                        continue;
                    }
                    _ => return None,
                };
                read[id] = true;
                min = min.min(offset);
                max[id] = max[id].max(offset);
                let base = id as u8;
                let dst = 0x84 | depth << 3;
                match kind {
                    TaKind::F64 => b.bytes(&[prefix, 0x41, 0x0f, 0x10, dst, 0xf0 | base]),
                    TaKind::I32 => b.bytes(&[0x66, 0x41, 0x0f, 0x6e, dst, 0xb0 | base]),
                    TaKind::U8 => b.bytes(&[0x41, 0x0f, 0xb6, 0x84, 0x30 | base]),
                    _ => return None,
                }
                b.bytes(&(offset * kind.elsize() as i32).to_le_bytes());
                if kind == TaKind::U8 {
                    b.bytes(&[0x66, 0x0f, 0x6e, 0xc0 | depth << 3]);
                }
                stack.push(31);
            }
            LoadLocal(s) => {
                let (reg, bits) = lookup(s)?;
                xmm(b, 0x66, 0x6f, depth, reg);
                stack.push(bits);
            }
            Const(n) => {
                splat(b, depth, literal(n)?);
                stack.push(31);
            }
            StoreLocal(s)
                if depth == 1
                    && s != *i
                    && s != *bound
                    && s as usize >= params
                    && output.is_none() =>
            {
                let bits = stack.pop()?;
                let reg = if let Some((r, _)) = lookup(s) {
                    locals[r as usize - 4].1 = bits;
                    r
                } else if locals.len() < 11 {
                    locals.push((s, bits));
                    3 + locals.len() as u8
                } else {
                    return None;
                };
                xmm(b, 0x66, 0x6f, reg, 0);
            }
            LoadNameForCall(name, _)
                if float
                    && Some(name) == region.callee
                    && region.inline.as_ref()?.magnitude()
                    && calls < 8 =>
            {
                // Clearing the sign is equivalent to x < 0 ? 0-x : x
                // only for ordered comparisons, including -0 and NaN.
                let [LoadLocal(s), CallWithThis(1, _), rest @ ..] = body.get(pc..)? else {
                    return None;
                };
                if !matches!(
                    (depth, rest),
                    (
                        0,
                        [
                            LoadNameForCall(..),
                            LoadLocal(_),
                            CallWithThis(1, _),
                            Lt | Le,
                            ..
                        ]
                    ) | (1, [Lt | Le, ..])
                ) {
                    return None;
                }
                pc += 2;
                calls += 1;
                splat(b, depth, i64::MAX as u64);
                xmm(b, 0x66, 0x54, depth, lookup(*s)?.0);
                stack.push(31);
            }
            Add | Sub | Mul | Div | Shr | BitOr if depth >= 2 => {
                let right = stack.pop()?;
                let left = stack.pop()?;
                let d = depth - 2;
                let bits = if float {
                    xmm(b, prefix, arithmetic(op)?, d, d + 1);
                    31
                } else {
                    match op {
                        Shr => {
                            splat(b, 15, 31);
                            xmm(b, 0x66, 0xdb, d + 1, 15);
                            xmm(b, 0x66, 0xe2, d, d + 1);
                            31
                        }
                        BitOr => {
                            xmm(b, 0x66, 0xeb, d, d + 1);
                            31
                        }
                        Add | Sub => {
                            let bits = left.max(right) + 1;
                            if bits > 52 {
                                return None;
                            }
                            xmm(
                                b,
                                0x66,
                                if matches!(op, Add) { 0xfe } else { 0xfa },
                                d,
                                d + 1,
                            );
                            bits
                        }
                        _ => return None,
                    }
                };
                stack.push(bits);
            }
            Lt | Le | Gt if depth == 2 && output.is_none() => {
                let [JumpIfFalse(t), value, StoreLocal(s), ..] = body.get(pc..)? else {
                    return None;
                };
                pc += 3;
                if *t as usize != head + 2 + pc || stack.iter().any(|&v| v > 31) {
                    return None;
                }
                stack.clear();
                let (dst, bits) = lookup(*s)?;
                if bits != 31 {
                    return None;
                }
                // Signed integer clamps can be a single PMINSD/PMAXSD.
                if !float && !matches!(op, Le) && std::is_x86_feature_detected!("sse4.1") {
                    if let ([LoadLocal(v), Const(n), ..], Const(m)) = (&body[pc - 6..], value) {
                        if v == s && literal(*n)? == literal(*m)? {
                            b.bytes(&[
                                0x66,
                                0x40 | (dst >> 3) << 2,
                                0x0f,
                                0x38,
                                if matches!(op, Lt) { 0x3d } else { 0x39 },
                                0xc1 | (dst & 7) << 3,
                            ]);
                            continue;
                        }
                    }
                }
                let mask = if float {
                    if matches!(op, Gt) {
                        return None;
                    }
                    xmm(b, prefix, 0xc2, 0, 1);
                    b.bytes(&[if matches!(op, Lt) { 1 } else { 2 }]);
                    0
                } else {
                    if matches!(op, Le) {
                        return None;
                    }
                    let r = u8::from(matches!(op, Lt));
                    xmm(b, 0x66, 0x66, r, 1 - r);
                    r
                };
                let replacement = match *value {
                    LoadLocal(v) if lookup(v)?.1 == 31 => lookup(v)?.0,
                    Const(n) => {
                        splat(b, 2, literal(n)?);
                        2
                    }
                    _ => return None,
                };
                xmm(b, 0x66, 0x6f, 3, mask);
                xmm(b, 0x66, 0xdb, 3, replacement);
                xmm(b, 0x66, 0xdf, mask, dst);
                xmm(b, 0x66, 0xeb, mask, 3);
                xmm(b, 0x66, 0x6f, dst, mask);
            }
            SetElemDrop if pc == body.len() && depth == 1 => {
                let id = output?;
                match views[id].1 {
                    TaKind::F64 => b.bytes(&[prefix, 0x41, 0x0f, 0x11, 4, 0xf0 | id as u8]),
                    TaKind::I32 => b.bytes(&[0x66, 0x41, 0x0f, 0x7e, 4, 0xb0 | id as u8]),
                    _ => return None,
                }
            }
            _ => return None,
        }
        if stack.len() > 4 {
            return None;
        }
    }
    let output = output?;
    if packed && read[output] {
        return None;
    }
    Some(Plan {
        code: code.code,
        calls,
        locals,
        min,
        max,
        output,
    })
}

pub(super) fn emit(
    a: &mut Asm,
    source: &Source<'_>,
    pcs: &[usize],
    head: usize,
    jump: usize,
    interp: &InterpLayout,
    region: &Region,
) -> Option<()> {
    use Op::*;
    let ops = source.jit_ops();
    let [Const(yes), JumpIfFalse(end), body @ .., LoadLocal(i), Const(one), Add, Const(zero), BitOr, StoreLocal(j), LoadLocal(k), LoadLocal(bound), Ge, JumpIfFalse(repeat), Jump(exit)] =
        &ops[head..jump]
    else {
        return None;
    };
    let params = source.numeric_arity()?;
    if i != j
        || i != k
        || i == bound
        || (*i as usize) < params
        || *exit as usize != jump + 1
        || exit != end
        || *repeat as usize != jump
        || source.constant(*yes) != Some((259, 0))
        || source.jit_const_num(*one)? != 1f64.to_bits()
        || source.jit_const_num(*zero)? != 0
        || !matches!(ops.get(jump + 1), Some(ReturnUndef))
        || !matches!(body.last(), Some(SetElemDrop))
    {
        return None;
    }
    let views = region.views.entries();
    if views.len() > 3 {
        return None;
    }
    let float = views.iter().all(|v| v.1 == TaKind::F64);
    if !float
        && !views
            .iter()
            .all(|v| matches!(v.1, TaKind::I32 | TaKind::U8))
    {
        return None;
    }
    let Plan {
        code,
        calls,
        locals,
        min,
        max,
        output,
    } = lower(source, region, body, head, i, bound, params, float, false)?;
    let pair = if float {
        lower(source, region, body, head, i, bound, params, float, true)
    } else {
        None
    };
    if calls != 0 && (interp.depth > i32::MAX as usize || interp.gc_tick > i32::MAX as usize) {
        return None;
    }
    let miss = pcs[head];
    for (s, _) in locals {
        a.load_byte_r15(i32::from(s) * 16);
        a.bytes(&[0x83, 0xf8, 4]);
        a.jcc(0x87, miss);
    }
    // esi = induction, edi = signed positive exclusive upper bound.
    for (s, r) in [(*i, 6u8), (*bound, 7)] {
        a.load_byte_r15(i32::from(s) * 16);
        a.bytes(&[0x83, 0xf8, 4]);
        a.jcc(0x85, miss);
        a.mem(&[0xf2, 0x41, 0x0f, 0x10], 0x87, i32::from(s) * 16 + 8);
        a.bytes(&[0xf2, 0x0f, 0x2c, 0xc0 | r << 3, 0x85, 0xc0 | r << 3 | r]);
        a.jcc(0x88, miss);
        a.bytes(&[0xf2, 0x0f, 0x2a, 0xc8 | r, 0x66, 0x0f, 0x2e, 0xc1]);
        a.jcc(0x85, miss);
    }
    a.bytes(&[0x39, 0xfe]);
    a.jcc(0x83, miss);
    a.bytes(&[0x81, 0xfe]);
    a.bytes(&(-min).to_le_bytes());
    a.jcc(0x82, miss);
    for id in 0..views.len() as u8 {
        a.bytes(&[0x66, 0x4d, 0x0f, 0x7e, 0xc0 | id << 3 | id]);
        a.bytes(&[0x8d, 0x87]);
        a.bytes(&max[id as usize].to_le_bytes());
        a.bytes(&[0x49, 0x39, 0x40 | id, 16]);
        a.jcc(0x82, miss);
        a.bytes(&[0x4d, 0x8b, 0x40 | id << 3 | id, 8]);
    }
    let start = a.label();
    let bail = a.label();
    let stop = a.label();
    if let Some(pair) = pair {
        // Check the entire prefixes through the last neighbour. r8..10
        // point at the respective subarray starts, including byte offsets.
        for id in 0..views.len() {
            if id == output {
                continue;
            }
            let disjoint = a.label();
            for (left, right) in [(id, output), (output, id)] {
                a.bytes(&[0x8d, 0x87]);
                a.bytes(&max[left].to_le_bytes());
                a.bytes(&[0x49, 0x8d, 0x14, 0xc0 | left as u8]);
                a.bytes(&[0x49, 0x39, 0xd0 | right as u8]);
                a.jcc(0x83, disjoint);
            }
            a.jmp(start);
            a.bind(disjoint);
        }
        let again = a.label();
        a.bind(again);
        a.bytes(&[0x8d, 0x46, 1, 0x39, 0xf8]);
        a.jcc(0x83, start);
        calls::poll(a, interp, 2 * calls, start);
        a.bytes(&pair.code);
        calls::commit(a, interp, 2 * calls);
        a.bytes(&[0x83, 0xc6, 2, 0x39, 0xfe]);
        a.jcc(0x83, pcs[jump + 1]);
        a.bytes(&[0x49, 0x8b, 0x84, 0x24]);
        a.bytes(&(crate::jit::JIT_CTX_INTERRUPT_OFF as u32).to_le_bytes());
        a.bytes(&[0x80, 0x38, 0]);
        a.jcc(0x84, again);
        a.jmp(stop);
    }
    a.bind(start);
    calls::poll(a, interp, calls, bail);
    a.bytes(&code);
    calls::commit(a, interp, calls);
    a.bytes(&[0xff, 0xc6, 0x39, 0xfe]);
    a.jcc(0x83, pcs[jump + 1]);
    a.bytes(&[0x49, 0x8b, 0x84, 0x24]);
    a.bytes(&(crate::jit::JIT_CTX_INTERRUPT_OFF as u32).to_le_bytes());
    a.bytes(&[0x80, 0x38, 0]);
    a.jcc(0x84, start);
    a.jmp(stop);
    for (label, to) in [(bail, miss), (stop, pcs[jump])] {
        a.bind(label);
        a.bytes(&[0xf2, 0x0f, 0x2a, 0xc6]);
        a.mem(&[0xf2, 0x41, 0x0f, 0x11], 0x87, i32::from(*i) * 16 + 8);
        a.jmp(to);
    }
    Some(())
}
