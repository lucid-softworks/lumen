//! Inline numeric expressions containing calls to guarded math intrinsics.
//! All lookups must be ordinary data reads. Prove every operand, target and
//! poll before the first PRNG transition so a miss can re-enter at LoadName.
use super::{numeric_call, prop_probe_offsets, string_call, Asm, Source};
use crate::builtins::scalar::FLOOR;
use crate::bytecode::{INTRINSIC_MATH_RANDOM as RANDOM, INTRINSIC_MATH_SQRT as SQRT};
use crate::{interpreter::InterpLayout, value::JitLayout};

use crate::jit::kernels::math_expr::{parse, Step};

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
                a.bytes(&(super::next_random as *const () as u64).to_le_bytes());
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
