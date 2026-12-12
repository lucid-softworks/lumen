//! Predicate operations that can consume their inputs without a runtime call.
//! The ordinary templates remain valid branch targets, even when a successful
//! predicate jumps directly to a successor of the following conditional.
use super::{numeric_call, prop_probe_offsets, Asm, Op};
use crate::{interpreter::InterpLayout, value::JitLayout};

// Both operands are objects in r8/r9. Check both decrements before either
// commit. Two aliases need a third live reference.
fn shared_pair(a: &mut Asm, strong: i32, slow: usize) {
    a.bytes(&[0x4d, 0x8b, 0x45, 0xe8, 0x4d, 0x8b, 0x4d, 0xf8]);
    a.bytes(&[0x49, 0x83, 0xb9]);
    a.bytes(&strong.to_le_bytes());
    a.bytes(&[1]);
    a.jcc(0x86, slow);
    a.bytes(&[
        0x4d, 0x39, 0xc8, 0x0f, 0x94, 0xc2, 0x0f, 0xb6, 0xd2, 0xff, 0xc2,
    ]);
    a.bytes(&[0x49, 0x39, 0x90]);
    a.bytes(&strong.to_le_bytes());
    a.jcc(0x86, slow);
}

fn drop_pair(a: &mut Asm, strong: i32) {
    for op in [0x88, 0x89] {
        a.bytes(&[0x49, 0xff, op]);
        a.bytes(&strong.to_le_bytes());
    }
}

// eax = boolean. Bypass boolean materialization and truthiness dispatch for
// a consumed condition. Only the successful arm skips the original bytecodes.
pub(super) fn finish(a: &mut Asm, ops: &[Op], pcs: &[usize], pc: usize, done: usize) {
    if let Some(Op::JumpIfFalse(target)) = ops.get(pc + 1).filter(|_| pc + 2 < pcs.len()) {
        a.add_sp(-32);
        a.bytes(&[0x84, 0xc0]);
        a.jcc(0x84, pcs[*target as usize]);
        a.jmp(pcs[pc + 2]);
    } else {
        a.bytes(&[0x0f, 0xb6, 0xc0, 0xc1, 0xe0, 8, 0x83, 0xc8, 3, 0x31, 0xd2]);
        a.store_pair_r13(-32);
        a.add_sp(-16);
        a.jmp(done);
    }
}

pub(super) fn equality(a: &mut Asm, layout: &JitLayout, op: Op, slow: usize) {
    let ne = matches!(op, Op::NotEq | Op::StrictNotEq);
    let strict = matches!(op, Op::StrictEq | Op::StrictNotEq);
    let have = a.label();
    let different = a.label();
    let both_objects = a.label();
    let bools = a.label();
    let numbers = a.label();
    a.load_byte_r13(-32);
    a.bytes(&[0x41, 0x0f, 0xb6, 0x4d, 0xf0, 0x39, 0xc8]); // ecx=rhs tag
    a.jcc(0x85, different);
    a.bytes(&[0x83, 0xf8, 4]);
    a.jcc(0x84, numbers);
    a.bytes(&[0x83, 0xf8, 8]);
    a.jcc(0x84, both_objects);
    a.bytes(&[0x83, 0xf8, 3]);
    a.jcc(0x87, slow); // string, symbol, BigInt
    a.jcc(0x84, bools);
    a.bytes(&[0xb0, 1]);
    a.jmp(have);
    a.bind(bools);
    a.bytes(&[
        0x41, 0x8a, 0x45, 0xe1, 0x41, 0x3a, 0x45, 0xf1, 0x0f, 0x94, 0xc0,
    ]);
    a.jmp(have);
    a.bind(numbers);
    a.bytes(&[
        0xf2, 0x41, 0x0f, 0x10, 0x45, 0xe8, 0x66, 0x41, 0x0f, 0x2e, 0x45, 0xf8, 0x0f, 0x94, 0xc0,
        0x0f, 0x9b, 0xc2, 0x20, 0xd0,
    ]);
    a.jmp(have);
    a.bind(both_objects);
    let strong = layout.rc_strong_off as i32;
    shared_pair(a, strong, slow);
    a.bytes(&[0x4d, 0x39, 0xc8, 0x0f, 0x94, 0xc0]);
    drop_pair(a, strong);
    a.jmp(have);
    a.bind(different);
    // Normalize to eax=larger tag, ecx=smaller. For loose equality the
    // smaller operand must be nullish or coercion may execute JS.
    let sorted = a.label();
    a.jcc(0x87, sorted);
    a.bytes(&[0x91]); // xchg eax,ecx
    a.bind(sorted);
    if !strict {
        a.bytes(&[0x83, 0xf9, 2]);
        a.jcc(0x87, slow);
    } else {
        a.bytes(&[0x83, 0xf9, 4]);
        a.jcc(0x87, slow);
    }
    let scalar = a.label();
    a.bytes(&[0x83, 0xf8, 4]);
    a.jcc(0x86, scalar);
    a.bytes(&[0x83, 0xf8, 5]);
    a.jcc(0x84, slow);
    a.bytes(&[
        0x49, 0x8b, 0x55, 0xf8, 0x41, 0x38, 0x45, 0xe0, 0x49, 0x0f, 0x44, 0x55, 0xe8,
    ]);
    if !strict {
        // Host installation clears ic_plain on each HTMLDDA object. Check
        // the actual operand, even when another realm has installed one.
        let ordinary = a.label();
        a.bytes(&[0x83, 0xf8, 8]);
        a.jcc(0x85, ordinary);
        a.bytes(&[0x80, 0xba]);
        a.bytes(&((layout.obj_from_rc + layout.obj_ic_plain) as i32).to_le_bytes());
        a.bytes(&[0]);
        a.jcc(0x84, slow);
        a.bind(ordinary);
    }
    a.guard_dec_strong_rdx(strong, slow);
    a.bytes(&[0x31, 0xc0]);
    a.jmp(have);
    a.bind(scalar);
    if strict {
        a.bytes(&[0x31, 0xc0]);
    } else {
        a.bytes(&[0x83, 0xf8, 2, 0x0f, 0x96, 0xc0]);
    }
    a.bind(have);
    if ne {
        a.bytes(&[0x34, 1]);
    }
}

// Function.prototype[@@hasInstance] is non-writable and non-configurable.
// The cached shape proves no own override. Read .prototype live, since its
// value may change without a shape transition.
pub(super) fn instance(
    a: &mut Asm,
    layout: &JitLayout,
    il: &InterpLayout,
    cache: usize,
    slow: usize,
) -> bool {
    let Some(offsets) = prop_probe_offsets(layout) else {
        return false;
    };
    if !il.valid
        || il.function_proto > i32::MAX as usize
        || layout.obj_is_constructor > i32::MAX as usize
    {
        return false;
    }
    let [body, _, _, _, proto, _, _, _, _, value, strong] = offsets;
    a.cmp_byte_r13(-16, 8);
    a.jcc(0x85, slow);
    a.cmp_byte_r13(-32, 8);
    a.jcc(0x85, slow);
    a.bytes(&[0x49, 0x8b, 0x44, 0x24, 32, 0x80, 0x38, 0]);
    a.jcc(0x84, slow);
    numeric_call::own_entry(a, layout, offsets, cache, Some(-16), slow);
    a.bytes(&[0x41, 0x80, 0xbb]);
    a.bytes(&(layout.obj_is_constructor as i32).to_le_bytes());
    a.bytes(&[0]);
    a.jcc(0x84, slow);
    a.bytes(&[0x49, 0x8b, 0x54, 0x24, 72, 0x48, 0x8b, 0x92]);
    a.bytes(&(il.function_proto as i32).to_le_bytes());
    a.bytes(&[0x49, 0x39, 0x93]);
    a.bytes(&proto.to_le_bytes());
    a.jcc(0x85, slow);
    a.bytes(&[0x48, 0x8b, 0x88]);
    a.bytes(&value.to_le_bytes());
    a.bytes(&[
        0x48, 0x89, 0xca, 0x48, 0xc1, 0xea, 48, 0x81, 0xfa, 0xf9, 0xff, 0, 0,
    ]);
    a.jcc(0x85, slow);
    a.bytes(&[0x48, 0xc1, 0xe1, 16, 0x48, 0xc1, 0xe9, 16]);
    shared_pair(a, strong, slow);
    let walk = a.label();
    let end = a.label();
    a.bytes(&[0x4c, 0x89, 0xc2, 0x31, 0xc0]);
    a.bind(walk);
    a.bytes(&[0x48, 0x8b, 0x92]);
    a.bytes(&(body + proto).to_le_bytes());
    a.bytes(&[0x48, 0x85, 0xd2]);
    a.jcc(0x84, end);
    a.bytes(&[0x48, 0x39, 0xca]);
    a.jcc(0x85, walk);
    a.bytes(&[0xb0, 1]);
    a.bind(end);
    drop_pair(a, strong);
    true
}
