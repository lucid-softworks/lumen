//! Borrow the receiver, index and method through an ASCII code-unit call.
//! Guards have no effects. A failed check restarts at the first field read.
use super::{emit_prop_receiver, numeric_call, prop_probe_offsets, Asm, Op, PropRecv, Source};
use crate::{
    bytecode::{CallIc, CALL_IC_EPOCH, INTRINSIC_ASCII_CODE_UNIT},
    interpreter::InterpLayout,
    lstr,
    value::{JitLayout, PACK_OBJ, PACK_STR},
};
use std::mem::offset_of;

fn field(op: Op) -> Option<(Option<u16>, u32)> {
    match op {
        Op::GetPropThis(n, _) => Some((None, n)),
        Op::GetPropLocal(slot, n, _) => Some((Some(slot), n)),
        _ => None,
    }
}

fn same(a: Op, b: Op) -> bool {
    match (a, b) {
        (Op::LoadLocal(x), Op::LoadLocal(y)) => x == y,
        _ => field(a).is_some() && field(a) == field(b),
    }
}

// Load a packed pointer at [rax + offset] into rdx after checking its tag.
fn pointer(a: &mut Asm, offset: i32, tag: u64, miss: usize) {
    a.mem(&[0x48, 0x8b], 0x90, offset);
    a.bytes(&[0x48, 0x89, 0xd0, 0x48, 0xc1, 0xe8, 48, 0x3d]);
    a.bytes(&((tag >> 48) as u32).to_le_bytes());
    a.jcc(0x85, miss);
    a.bytes(&[0x48, 0xc1, 0xe2, 16, 0x48, 0xc1, 0xea, 16]);
}

pub(super) fn emit(
    a: &mut Asm,
    source: &Source<'_>,
    layout: &JitLayout,
    interp: &InterpLayout,
    pcs: &[usize],
    pc: usize,
) -> Option<usize> {
    let ops = source.jit_ops();
    let at = match &ops[pc..] {
        [index, text, Op::GetProp(..), Op::Lt, Op::JumpIfFalse(_), recv, Op::GetMethod(..), arg, Op::CallWithThis(1, _), _, ..]
            if same(*text, *recv) && same(*index, *arg) && source.site(pc + 2).length =>
        {
            pc + 5
        }
        [_, Op::GetMethod(..), _, Op::CallWithThis(1, _), _, ..] => pc,
        _ => return None,
    };
    let (text_slot, _) = field(ops[at])?;
    let method = source.site(at + 1);
    let call = source.site(at + 3).cache;
    if !interp.valid || !method.code_unit || call == 0 {
        return None;
    }
    let offsets = prop_probe_offsets(layout)?;
    let proto = i32::try_from(interp.string_proto).ok()?;
    let depth = i32::try_from(interp.depth).ok()?;
    let tick = i32::try_from(interp.gc_tick).ok()?;
    let data = i32::try_from(layout.gc_data_off).ok()?;
    let arg = ops[at + 2];
    let index = if at == pc { at + 2 } else { pc };
    let text = if at == pc { at } else { pc + 1 };
    let miss = a.label();
    let entry = |a: &mut Asm, slot: Option<u16>, i| {
        emit_prop_receiver(a, slot.map_or(PropRecv::This, PropRecv::Slot), miss);
        a.bytes(&[0x4d, 0x89, 0xd3]); // r11 = receiver
        numeric_call::own_entry(a, layout, offsets, source.site(i).cache, None, miss);
    };
    // Both operands must be plain data. We can read the index early
    // because no getter or coercion can run on the successful path.
    if let Op::LoadLocal(slot) = arg {
        let off = i32::from(slot) * 16;
        a.mem(&[0x41, 0x80], 0xbf, off);
        a.bytes(&[4]);
        a.jcc(0x85, miss);
        a.mem(&[0xf2, 0x49, 0x0f, 0x2c], 0x8f, off + 8);
    } else {
        let (slot, _) = field(arg)?;
        entry(a, slot, index);
        // Packed non-numbers are NaNs, which convert to the i64::MIN sentinel.
        a.mem(&[0xf2, 0x48, 0x0f, 0x2c], 0x88, offsets[9]);
    }
    entry(a, text_slot, text);
    pointer(a, offsets[9], PACK_STR, miss);
    a.bytes(&[0x49, 0x89, 0xd2]); // r10 = borrowed string
    a.mem(&[0x41, 0xf7], 0x82, lstr::CAP_OFF as i32);
    a.bytes(&lstr::ASCII_HINT.to_le_bytes());
    a.jcc(0x84, miss);
    a.mem(&[0x41, 0x8b], 0x82, lstr::LEN_OFF as i32);
    // An in-range truncated index also proves the original number < length.
    // Negative integers, NaNs and overflow all fail the unsigned check.
    a.bytes(&[0x48, 0x39, 0xc1]);
    a.jcc(0x83, miss);

    // Look up the actual method on this realm's String prototype. Its
    // name only selects candidates. The live call cache proves identity.
    a.bytes(&[0x4d, 0x8b, 0x5c, 0x24, 0x48]);
    a.mem(&[0x4d, 0x8b], 0x9b, proto);
    numeric_call::own_entry_tag(
        a,
        layout,
        offsets,
        method.cache,
        layout.exotic_strwrap_tag,
        miss,
    );
    pointer(a, offsets[9], PACK_OBJ, miss);
    a.bytes(&[0x48, 0x81, 0xc2]);
    a.bytes(&data.to_le_bytes());
    a.bytes(&[0x49, 0xb8]);
    a.bytes(&call.to_le_bytes());
    a.mem(&[0x49, 0x3b], 0x90, offset_of!(CallIc, callee) as i32);
    a.jcc(0x85, miss);
    a.mem(&[0x41, 0x80], 0xb8, offset_of!(CallIc, intrinsic) as i32);
    a.bytes(&[INTRINSIC_ASCII_CODE_UNIT]);
    a.jcc(0x85, miss);
    a.bytes(&[0x48, 0xb8]);
    a.bytes(&(&CALL_IC_EPOCH as *const _ as u64).to_le_bytes());
    a.bytes(&[0x8b, 0x00]);
    a.mem(&[0x41, 0x3b], 0x80, offset_of!(CallIc, epoch) as i32);
    a.jcc(0x85, miss);
    a.bytes(&[0x49, 0x8b, 0x84, 0x24]);
    a.bytes(&(offset_of!(super::super::JitCtx, genv) as i32).to_le_bytes());
    a.mem(&[0x49, 0x3b], 0x80, offset_of!(CallIc, global_env) as i32);
    a.jcc(0x85, miss);
    numeric_call::poll(a, depth, tick, miss);
    a.mem(&[0x41, 0x89], 0x83, tick);
    a.bytes(&[0x41, 0x0f, 0xb6, 0x8c, 0x0a]); // ecx = byte [r10 + rcx + data]
    a.bytes(&(lstr::DATA_OFF as i32).to_le_bytes());
    a.bytes(&[0xf2, 0x0f, 0x2a, 0xc1]);
    a.bytes(&[0x41, 0xc6, 0x45, 0, 4, 0xf2, 0x41, 0x0f, 0x11, 0x45, 8]);
    a.add_sp(16);
    a.jmp(pcs[at + 4]);
    a.bind(miss);
    Some(at + 4)
}
