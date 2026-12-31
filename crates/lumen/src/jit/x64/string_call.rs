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

// When a bounds check leads into an inlined method, a loop often
// reuses exactly the receiver already owned by its private frame slot.
// Verify the current method and slot before eliding the clone and store.
fn inline_entry(a: &mut Asm, source: &Source<'_>, layout: &JitLayout, pcs: &[usize], at: usize) {
    let [recv, Op::GetMethod(..), Op::InlineGuard(..), Op::Pop, Op::StoreLocal(dst), _, ..] =
        &source.jit_ops()[at..]
    else {
        return;
    };
    let recv = match recv {
        Op::LoadThis => PropRecv::This,
        Op::LoadLocal(s) => PropRecv::Slot(*s),
        _ => return,
    };
    let Some(target) = source.site(at + 2).guard.filter(|g| g.argc == 0) else {
        return;
    };
    let Some(method) = source.site(at + 1).preferred else {
        return;
    };
    // A miss here resumes after the proven comparison.
    let miss = pcs[at];
    emit_prop_receiver(a, recv, miss);
    let off = 16 * i32::from(*dst);
    a.mem(&[0x41, 0x80], 0xbf, off);
    a.bytes(&[8]);
    a.jcc(0x85, miss);
    a.mem(&[0x4d, 0x3b], 0x97, off + 8); // cmp r10, [r15 + off + 8]
    a.jcc(0x85, miss);
    if super::emit_prop_word(a, layout, method, None, miss)
        && super::predicates::target(a, layout, target, true, miss)
    {
        a.jmp(pcs[at + 5]);
    }
}

// A cursor often keeps both the source string and index on one object.
// On the matching shape, a check of the higher slot proves both bounds.
// The entries base stays in rax until both descriptors have been checked.
// A layout change goes to the live probes before touching the stack.
fn cursor_fields(
    a: &mut Asm,
    source: &Source<'_>,
    layout: &JitLayout,
    index: usize,
    text: usize,
) -> Option<usize> {
    let (slot, _) = field(source.jit_ops()[index])?;
    if field(source.jit_ops()[text])?.0 != slot {
        return None;
    }
    let i = source.site(index).preferred?;
    let t = source.site(text).preferred?;
    if i.depth != 0 || t.depth != 0 || i.recv_shape != t.recv_shape || i.slot == t.slot {
        return None;
    }
    let (hi, lo) = if i.slot > t.slot { (i, t) } else { (t, i) };
    let offset = |slot: u32, member: usize| {
        let start = layout.entry_size.checked_mul(slot as usize)?;
        i32::try_from(start.checked_add(member)?).ok()
    };
    let flags = offset(lo.slot, layout.entry_accessor)?;
    let number = offset(i.slot, layout.entry_value)?;
    let string = offset(t.slot, layout.entry_value)?;
    let retry = a.label();
    let recv = slot.map_or(PropRecv::This, PropRecv::Slot);
    if !super::emit_prop_word(a, layout, hi, Some(recv), retry) {
        a.bind(retry);
        return None;
    }
    a.mem(&[0xf6], 0x80, flags);
    a.bytes(&[crate::value::PROP_ACCESSOR as u8]);
    a.jcc(0x85, retry);
    a.mem(&[0xf2, 0x48, 0x0f, 0x2c], 0x88, number);
    pointer(a, string, PACK_STR, retry);
    a.bytes(&[0x49, 0x89, 0xd2]); // r10 = borrowed string
    let ready = a.label();
    a.jmp(ready);
    a.bind(retry);
    Some(ready)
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
    // If the call is inside another inlined frame, the bounds check can
    // still use the same guarded inputs and continue at the inlined body.
    let (index, text, call_at, below) = match &ops[pc..] {
        [Op::LoadLocal(idx), Op::GetPropLocal(receiver, ..), Op::Lt, Op::JumpIfFalse(_), Op::LoadLocal(s), Op::GetMethod(..), Op::LoadLocal(arg), Op::CallWithThis(1, _), _, ..]
            if idx == arg
                && receiver == s
                && source.site(pc + 1).length
                && source.site(pc + 5).code_unit =>
        {
            // The length property of a primitive string is immutable.
            // Both reads borrow the same local until the method call.
            (pc, pc + 4, Some(pc + 4), pc + 4)
        }
        [index, text, Op::GetProp(..), Op::Lt, Op::JumpIfFalse(_), recv, Op::GetMethod(..), arg, Op::CallWithThis(1, _), _, ..]
            if same(*text, *recv)
                && same(*index, *arg)
                && source.site(pc + 2).length
                && source.site(pc + 6).code_unit =>
        {
            (pc, pc + 1, Some(pc + 5), pc + 5)
        }
        [_, _, Op::GetProp(..), Op::Lt, Op::JumpIfFalse(_), _, ..]
            if source.site(pc + 2).length =>
        {
            (pc, pc + 1, None, pc + 5)
        }
        [_, _, Op::GetProp(..), Op::Lt, Op::JumpIfFalsePeek(_), Op::Pop, _, ..]
            if source.site(pc + 2).length =>
        {
            (pc, pc + 1, None, pc + 6)
        }
        [_, _, Op::GetProp(..), Op::Ge, Op::JumpIfFalse(t), _, ..]
            if source.site(pc + 2).length =>
        {
            (pc, pc + 1, None, *t as usize)
        }
        [_, Op::GetMethod(..), _, Op::CallWithThis(1, _), _, ..]
            if source.site(pc + 1).code_unit =>
        {
            (pc + 2, pc, Some(pc), pc)
        }
        _ => return None,
    };
    let text_field = field(ops[text]);
    if !matches!(ops[text], Op::LoadLocal(_)) && text_field.is_none() {
        return None;
    }
    let arg = ops[index];
    if !matches!(arg, Op::LoadLocal(_)) && field(arg).is_none() {
        return None;
    }
    if !interp.valid || call_at.is_some_and(|at| source.site(at + 3).cache == 0) {
        return None;
    }
    let offsets = prop_probe_offsets(layout)?;
    let proto = i32::try_from(interp.string_proto).ok()?;
    let depth = i32::try_from(interp.depth).ok()?;
    let tick = i32::try_from(interp.gc_tick).ok()?;
    let data = i32::try_from(layout.gc_data_off).ok()?;
    let miss = a.label();
    let entry = |a: &mut Asm, slot: Option<u16>, i| {
        emit_prop_receiver(a, slot.map_or(PropRecv::This, PropRecv::Slot), miss);
        a.bytes(&[0x4d, 0x89, 0xd3]); // r11 = receiver
        numeric_call::own_entry(a, layout, offsets, source.site(i).cache, None, miss);
    };
    let ready = cursor_fields(a, source, layout, index, text);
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
    if let Some((slot, _)) = text_field {
        entry(a, slot, text);
        pointer(a, offsets[9], PACK_STR, miss);
        a.bytes(&[0x49, 0x89, 0xd2]); // r10 = borrowed string
    } else if let Op::LoadLocal(slot) = ops[text] {
        let off = i32::from(slot) * 16;
        a.mem(&[0x41, 0x80], 0xbf, off);
        a.bytes(&[6]);
        a.jcc(0x85, miss);
        a.mem(&[0x4d, 0x8b], 0x97, off + 8); // r10 = borrowed local
    }
    if let Some(label) = ready {
        a.bind(label);
    }
    a.mem(&[0x41, 0xf7], 0x82, lstr::CAP_OFF as i32);
    a.bytes(&lstr::ASCII_HINT.to_le_bytes());
    a.jcc(0x84, miss);
    a.mem(&[0x41, 0x8b], 0x82, lstr::LEN_OFF as i32);
    // An in-range truncated index also proves the original number < length.
    // Negative integers, NaNs and overflow all fail the unsigned check.
    a.bytes(&[0x48, 0x39, 0xc1]);
    a.jcc(0x83, miss);

    let Some(at) = call_at else {
        inline_entry(a, source, layout, pcs, below);
        a.jmp(pcs[below]);
        a.bind(miss);
        return Some(pc + 5);
    };
    let method = source.site(at + 1);
    let call = source.site(at + 3).cache;
    // Look up the actual method on this realm's String prototype. Its
    // name only selects candidates. The live call cache proves identity.
    a.bytes(&[0x4d, 0x8b, 0x5c, 0x24, 0x48]);
    a.mem(&[0x4d, 0x8b], 0x9b, proto);
    numeric_call::own_entry_tag::<1>(
        a,
        layout,
        offsets,
        method.cache,
        layout.exotic_strwrap_tag,
        miss,
    );
    let intrinsic = if method.char_at {
        crate::bytecode::INTRINSIC_CHAR_AT
    } else {
        INTRINSIC_ASCII_CODE_UNIT
    };
    guard_builtin(a, offsets[9], data, call, intrinsic, miss);
    numeric_call::poll(a, depth, tick, miss);
    a.mem(&[0x41, 0x89], 0x83, tick);
    a.bytes(&[0x41, 0x0f, 0xb6, 0x8c, 0x0a]); // ecx = byte [r10 + rcx + data]
    a.bytes(&(lstr::DATA_OFF as i32).to_le_bytes());
    if method.char_at {
        // The character table is initialized by the interpreter layout
        // probe. The ASCII hint proved the byte is a valid table index.
        a.mem(&[0x49, 0x8b], 0x83, interp.latin1_units as i32);
        a.bytes(&[0x48, 0x8b, 0x04, 0xc8, 0x48, 0xff, 0x00]);
        a.bytes(&[0x41, 0xc6, 0x45, 0, 6, 0x49, 0x89, 0x45, 8]);
    } else {
        a.bytes(&[0xf2, 0x0f, 0x2a, 0xc1]);
        a.bytes(&[0x41, 0xc6, 0x45, 0, 4, 0xf2, 0x41, 0x0f, 0x11, 0x45, 8]);
    }
    a.add_sp(16);
    a.jmp(pcs[at + 4]);
    a.bind(miss);
    Some(at + 4)
}

// The own-data probe left the live entry in rax. Check the first call
// cache way against the current function, epoch, realm and intrinsic.
pub(super) fn guard_builtin(
    a: &mut Asm,
    value: i32,
    data: i32,
    call: usize,
    intrinsic: u8,
    miss: usize,
) {
    pointer(a, value, PACK_OBJ, miss);
    a.bytes(&[0x48, 0x81, 0xc2]);
    a.bytes(&data.to_le_bytes());
    a.bytes(&[0x49, 0xb8]);
    a.bytes(&call.to_le_bytes());
    a.mem(&[0x49, 0x3b], 0x90, offset_of!(CallIc, callee) as i32);
    a.jcc(0x85, miss);
    a.mem(&[0x41, 0x80], 0xb8, offset_of!(CallIc, intrinsic) as i32);
    a.bytes(&[intrinsic]);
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
}

// A numeric wrapper may return a code unit immediately or send wide
// characters through an arbitrary slow path. Prove that the first arm
// returns the unmodified result for the entire ASCII range.
pub(super) fn ascii_return(source: &Source<'_>) -> Option<[usize; 3]> {
    use Op::*;
    // A lexical result temporary starts in the TDZ. It is not the
    // parameter and cannot be captured in an activation-free leaf.
    let start = usize::from(matches!(source.jit_ops(), [Tdz(s), ..] if *s != 0));
    let [GetPropThis(..), GetMethod(..), LoadLocal(0), CallWithThis(1, _), tail @ ..] =
        &source.jit_ops()[start..]
    else {
        return None;
    };
    let method = source.site(start + 1);
    let caches = [0, 1, 3].map(|pc| source.site(start + pc).cache);
    if !method.code_unit || method.char_at || caches.contains(&0) {
        return None;
    }
    let accepted = match tail {
        [Return, ..] => true,
        [StoreLocal(s), LoadLocal(t), Const(k), Le, JumpIfTruePeek(to), ..] if s == t => {
            source
                .jit_const_num(*k)
                .is_some_and(|x| f64::from_bits(x) >= 127.0)
                && matches!(source.jit_ops().get(*to as usize..),Some([JumpIfFalse(_),LoadLocal(v),Return,..]) if v==s)
        }
        _ => false,
    };
    accepted.then_some(caches)
}

// Numeric call entry. r8, r10 and ecx are live across a miss. The
// receiver and argument are already tagged Object and Number.
pub(super) fn borrowed_ascii(
    a: &mut Asm,
    caches: [usize; 3],
    layout: &JitLayout,
    interp: &InterpLayout,
    offsets: [i32; 11],
    receiver: Option<i32>,
    miss: usize,
) {
    let retry = a.label();
    let done = a.label();
    a.bytes(&[0x41, 0x50, 0x41, 0x52, 0x51]); // push r8,r10,rcx
    numeric_call::own_entry(a, layout, offsets, caches[0], receiver, retry);
    pointer(a, offsets[9], PACK_STR, retry);
    a.bytes(&[0x49, 0x89, 0xd2]); // r10 = string
    if receiver.is_some() {
        a.mem(&[0xf2, 0x49, 0x0f, 0x2c], 0x8d, -8); // rcx = trunc(argument)
    } else {
        a.bytes(&[0xf2, 0x48, 0x0f, 0x2c, 0xc8]); // rcx = trunc(xmm0)
    }
    // Byte length is an upper bound even when the source is UTF-8.
    a.mem(&[0x41, 0x8b], 0x82, lstr::LEN_OFF as i32);
    a.bytes(&[0x48, 0x39, 0xc1]);
    a.jcc(0x83, retry);
    a.bytes(&[0x4d, 0x8b, 0x5c, 0x24, 0x48]);
    a.mem(&[0x4d, 0x8b], 0x9b, interp.string_proto as i32);
    numeric_call::own_entry_tag::<1>(
        a,
        layout,
        offsets,
        caches[1],
        layout.exotic_strwrap_tag,
        retry,
    );
    guard_builtin(
        a,
        offsets[9],
        layout.gc_data_off as i32,
        caches[2],
        INTRINSIC_ASCII_CODE_UNIT,
        retry,
    );
    let cached = a.label();
    let loaded = a.label();
    a.mem(&[0x41, 0xf7], 0x82, lstr::CAP_OFF as i32);
    a.bytes(&lstr::ASCII_HINT.to_le_bytes());
    a.jcc(0x84, cached);
    a.bytes(&[0x41, 0x0f, 0xb6, 0x8c, 0x0a]);
    a.bytes(&(lstr::DATA_OFF as i32).to_le_bytes());
    a.jmp(loaded);
    a.bind(cached);
    // The proven return arm only covers ASCII. A cached unit beyond
    // that range must still run the wrapper's own conditional logic.
    a.bytes(&[0x4d, 0x89, 0xd1]); // r9 = r10
    super::fast_paths::cached_unit(a, interp, 127, retry);
    a.bind(loaded);
    a.bytes(&[0xf2, 0x0f, 0x2a, 0xc1]); // xmm0 = code unit
    a.bytes(&[0x59, 0x41, 0x5a, 0x41, 0x58]);
    a.jmp(done);
    a.bind(retry);
    a.bytes(&[0x59, 0x41, 0x5a, 0x41, 0x58]);
    a.jmp(miss);
    a.bind(done);
}
