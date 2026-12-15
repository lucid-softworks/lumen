//! Inline numeric expressions containing calls to guarded math intrinsics.
//! All lookups must be ordinary data reads. Prove every operand, target and
//! poll before the first PRNG transition so a miss can re-enter at LoadName.
use super::{numeric_call, prop_probe_offsets, string_call, Asm, Op, Source};
use crate::bytecode::{
    INTRINSIC_MATH_FLOOR as FLOOR, INTRINSIC_MATH_RANDOM as RANDOM, INTRINSIC_MATH_SQRT as SQRT,
};
use crate::{interpreter::InterpLayout, value::JitLayout};

enum Step {
    Local(i32),
    Number(u64),
    Binary(u8),
    Call { start: usize, at: usize, id: u8 },
}

// Track nested argument boundaries separately from the number stack.
// Reject control flow, captured bindings and any possible user code.
fn parse(source: &Source<'_>, start: usize) -> Option<(Vec<Step>, usize)> {
    let mut steps = Vec::new();
    let mut open = Vec::new();
    let mut depth = 0usize;
    let mut at = start;
    let ops = source.jit_ops();
    while at - start < 32 {
        match *ops.get(at)? {
            Op::LoadName(..) if matches!(ops.get(at + 1), Some(Op::GetMethod(..))) => {
                let id = source.site(at + 1).math?;
                if id == FLOOR && !std::is_x86_feature_detected!("sse4.1") {
                    return None;
                }
                open.push((at, depth, id));
                at += 1;
            }
            Op::Const(k) => {
                steps.push(Step::Number(source.jit_const_num(k)?));
                depth += 1;
            }
            Op::LoadLocal(n) => {
                steps.push(Step::Local(i32::from(n) * 16));
                depth += 1;
            }
            op @ (Op::Add | Op::Sub | Op::Mul | Op::Div) => {
                if depth < open.last()?.1 + 2 {
                    return None;
                }
                steps.push(Step::Binary(match op {
                    Op::Add => 0x58,
                    Op::Sub => 0x5c,
                    Op::Mul => 0x59,
                    _ => 0x5e,
                }));
                depth -= 1;
            }
            Op::CallWithThis(n, _) => {
                let (start, base, id) = open.pop()?;
                if n != u16::from(id != RANDOM)
                    || depth != base + usize::from(n)
                    || source.site(at).cache == 0
                {
                    return None;
                }
                steps.push(Step::Call { start, at, id });
                depth = base + 1;
                if open.is_empty() {
                    return Some((steps, at + 1));
                }
            }
            _ => return None,
        }
        at += 1;
    }
    None
}

pub(super) fn emit(
    a: &mut Asm,
    source: &Source<'_>,
    layout: &JitLayout,
    interp: &InterpLayout,
    start: usize,
    probe: usize,
    pcs: &[usize],
) -> Option<()> {
    if !interp.valid {
        return None;
    }
    let (steps, end) = parse(source, start)?;
    let done = *pcs.get(end)?;
    let offsets = prop_probe_offsets(layout)?;
    let depth = i32::try_from(interp.depth).ok()?;
    let tick = i32::try_from(interp.gc_tick).ok()?;
    let data = i32::try_from(layout.gc_data_off).ok()?;
    let miss = a.label();
    let mut calls = 0;
    for step in &steps {
        match *step {
            Step::Local(off) => {
                a.mem(&[0x41, 0x80], 0xbf, off);
                a.bytes(&[4]);
                a.jcc(0x85, miss);
            }
            Step::Call { start, at, id } => {
                a.bytes(&[0x49, 0xb8]);
                a.bytes(&source.site(start).cache.to_le_bytes());
                a.bytes(&[0x48, 0xb8]);
                a.bytes(&probe.to_le_bytes());
                a.bytes(&[0xff, 0xd0, 0x48, 0x85, 0xc0]);
                a.jcc(0x84, miss);
                a.bytes(&[0x49, 0x89, 0xc3]);
                numeric_call::own_entry_tag::<1>(
                    a,
                    layout,
                    offsets,
                    source.site(start + 1).cache,
                    layout.exotic_none_tag,
                    miss,
                );
                string_call::guard_builtin(a, offsets[9], data, source.site(at).cache, id, miss);
                calls += 1;
            }
            _ => {}
        }
    }
    numeric_call::poll(a, depth, tick, miss);
    for _ in 1..calls {
        a.bytes(&[0xff, 0xc0, 0xa9]); // inc eax; test eax, poll mask
        a.bytes(&crate::interpreter::GC_CALL_POLL_MASK.to_le_bytes());
        a.jcc(0x84, miss);
    }
    a.mem(&[0x41, 0x89], 0x83, tick);
    // xmm0 holds the top value. Spill only lower operands into the
    // unused operand stack. The original bytecodes need at least this
    // many slots and no helper here can allocate or inspect the frame.
    let mut sp = 0;
    for step in steps {
        if matches!(
            step,
            Step::Local(_) | Step::Number(_) | Step::Call { id: RANDOM, .. }
        ) {
            if sp != 0 {
                a.mem(&[0xf2, 0x41, 0x0f, 0x11], 0x85, sp - 8);
            }
            sp += 8;
        }
        match step {
            Step::Local(off) => a.mem(&[0xf2, 0x41, 0x0f, 0x10], 0x87, off + 8),
            Step::Number(bits) => {
                a.bytes(&[0x48, 0xb8]);
                a.bytes(&bits.to_le_bytes());
                a.bytes(&[0x66, 0x48, 0x0f, 0x6e, 0xc0]);
            }
            Step::Binary(op) => {
                sp -= 8;
                a.mem(&[0xf2, 0x41, 0x0f, 0x10], 0x8d, sp - 8); // xmm1=lhs
                a.bytes(&[0xf2, 0x0f, op, 0xc8, 0x0f, 0x28, 0xc1]);
            }
            Step::Call { id: RANDOM, .. } => {
                a.bytes(&[0x48, 0xb8]);
                a.bytes(&(crate::builtins::next_random as *const () as u64).to_le_bytes());
                a.bytes(&[0xff, 0xd0]);
            }
            Step::Call { id: FLOOR, .. } => a.bytes(&[0x66, 0x0f, 0x3a, 0x0b, 0xc0, 9]),
            Step::Call { id: SQRT, .. } => a.bytes(&[0xf2, 0x0f, 0x51, 0xc0]),
            _ => unreachable!(),
        }
    }
    debug_assert_eq!(sp, 8);
    a.bytes(&[0x41, 0xc6, 0x45, 0, 4, 0xf2, 0x41, 0x0f, 0x11, 0x45, 8]);
    a.add_sp(16);
    a.jmp(done);
    a.bind(miss);
    Some(())
}
