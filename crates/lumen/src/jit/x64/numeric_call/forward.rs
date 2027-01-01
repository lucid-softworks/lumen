//! Inline forward branches ending in a discarded method call. The
//! destination supplies a read-only predicate entry which can certify
//! an immediate return. No frame or owner changes until both calls pass.
use super::{field, Asm, CallIc, JitCode, JitLayout, Op, Source};
use crate::bytecode::{
    CALL_IC_NUMERIC, IC_OFF_DEPTH, IC_OFF_HOLDER_SHAPE, IC_OFF_RECV_SHAPE, IC_OFF_SLOT,
};
use std::mem::offset_of;

pub(super) struct Arm {
    condition: i32,
    field: usize,
    number: u64,
    cc: u8,
    receiver: i32,
    method: usize,
    call: usize,
}

pub(super) fn arms(chunk: &Source<'_>, argc: usize) -> Vec<Arm> {
    let ops = chunk.jit_ops();
    let mut result = Vec::new();
    let mut pc = 0;
    while result.len() < 6 {
        let Some(
            [Op::GetPropLocal(s, ..), Op::Const(k), cmp, Op::JumpIfFalse(other), Op::LoadLocal(r), Op::GetMethod(..), Op::CallWithThis(0, _), Op::Pop, exit, ..],
        ) = ops.get(pc..)
        else {
            break;
        };
        if *r as usize >= argc || *s as usize >= argc || *other as usize <= pc {
            break;
        }
        if !matches!(exit, Op::ReturnUndef)
            && !matches!(exit,Op::Jump(t) if matches!(ops.get(*t as usize),Some(Op::ReturnUndef)))
        {
            break;
        }
        let Some(cc) = super::condition(cmp) else {
            break;
        };
        let Some(number) = chunk.jit_const_num(*k) else {
            break;
        };
        let arg = |s: u16| 16 * (s as i32 - argc as i32);
        let call = chunk.site(pc + 6).cache;
        if call == 0 {
            break;
        }
        result.push(Arm {
            condition: arg(*s),
            field: chunk.site(pc).cache,
            number,
            cc,
            receiver: arg(*r),
            method: chunk.site(pc + 5).cache,
            call,
        });
        pc = *other as usize;
    }
    result
}

// ecx=-1 is outside the argument encoding. Only a simple zero-argument
// leaf can answer this probe. All other entries fail their arity guard.
pub(super) fn predicate(
    a: &mut Asm,
    chunk: &Source<'_>,
    layout: &JitLayout,
    offsets: [i32; 11],
    early: Option<(&[Op], u8)>,
    miss: usize,
) {
    let Some(([Op::GetPropThis(..), Op::Const(k)], cc)) = early else {
        return;
    };
    let normal = a.label();
    a.bytes(&[0x83, 0xf9, 0xff]);
    a.jcc(0x85, normal);
    field(a, layout, offsets, chunk.site(0).cache, None, 0, miss);
    super::super::numeric_loop::constant(a, 1, chunk.jit_const_num(*k).unwrap());
    a.bytes(&[0x66, 0x0f, 0x2e, 0xc1]);
    a.jcc(0x8a, miss);
    a.jcc(cc, miss);
    a.bytes(&[0xb8, 1, 0, 0, 0, 0xc3]);
    a.bind(normal);
}

pub(super) fn emit(a: &mut Asm, arms: &[Arm], layout: &JitLayout, offsets: [i32; 11], miss: usize) {
    let invoke = a.label();
    for arm in arms {
        let next = a.label();
        field(a, layout, offsets, arm.field, Some(arm.condition), 0, miss);
        super::super::numeric_loop::constant(a, 1, arm.number);
        a.bytes(&[0x66, 0x0f, 0x2e, 0xc1]);
        a.jcc(0x8a, miss);
        a.jcc(arm.cc ^ 1, next);
        a.mem(&[0x4d, 0x8b], 0x9d, arm.receiver + 8); // r11=receiver
        a.bytes(&[0x49, 0xb9]);
        a.bytes(&arm.method.to_le_bytes()); // r9=property site
        a.bytes(&[0x48, 0xba]);
        a.bytes(&arm.call.to_le_bytes()); // rdx=call site
        a.jmp(invoke);
        a.bind(next);
    }
    a.jmp(miss);
    a.bind(invoke);
    invoke_method(a, layout, offsets, u32::MAX, miss);
}

// A distinct negative encoding requests the read-only, register-only
// character entry. Only the matching leaf accepts it. The caller retains
// ownership of the receiver and commits the depth and tick checks.
pub(super) const CHARACTER: u32 = u32::MAX - 1;

pub(super) fn character(
    a: &mut Asm,
    source: &Source<'_>,
    layout: &JitLayout,
    offsets: [i32; 11],
    receiver: i32,
    miss: usize,
) {
    // It is safe to borrow the argument first. A getter on either read
    // resumes the original method before any externally visible effect.
    field(
        a,
        layout,
        offsets,
        source.site(2).cache,
        Some(receiver),
        0,
        miss,
    );
    a.mem(&[0x4d, 0x8b], 0x9d, receiver + 8); // r11 = receiver
    a.bytes(&[0x49, 0xb9]);
    a.bytes(&source.site(1).cache.to_le_bytes()); // r9 = property cache
    a.bytes(&[0x48, 0xba]);
    a.bytes(&source.site(3).cache.to_le_bytes()); // rdx = call cache
    invoke_method(a, layout, offsets, CHARACTER, miss);
}

fn invoke_method(a: &mut Asm, layout: &JitLayout, offsets: [i32; 11], encoding: u32, miss: usize) {
    // Preserve the receiver and the outer argument encoding. Match
    // only the primary property way, on the object or its direct prototype.
    let restore = a.label();
    a.bytes(&[0x51, 0x41, 0x53]);
    let [body, exotic, plain, shape, proto, entries, len, size, flags, value, _] = offsets;
    let check = |a: &mut Asm, key: u32| {
        a.mem(&[0x4d, 0x8d], 0x9b, body);
        a.ordinary(3, plain, exotic, layout.exotic_none_tag, restore);
        a.mem(&[0x41, 0x8b], 0x83, shape);
        a.mem(&[0x41, 0x39], 0x81, key as i32);
        a.jcc(0x85, restore);
    };
    check(a, IC_OFF_RECV_SHAPE);
    let own = a.label();
    a.mem(&[0x41, 0x80], 0xb9, IC_OFF_DEPTH as i32);
    a.bytes(&[0]);
    a.jcc(0x84, own);
    a.mem(&[0x41, 0x80], 0xb9, IC_OFF_DEPTH as i32);
    a.bytes(&[1]);
    a.jcc(0x85, restore);
    a.mem(&[0x4d, 0x8b], 0x9b, proto);
    a.bytes(&[0x4d, 0x85, 0xdb]);
    a.jcc(0x84, restore);
    check(a, IC_OFF_HOLDER_SHAPE);
    a.bind(own);
    a.mem(&[0x41, 0x8b], 0x81, IC_OFF_SLOT as i32);
    a.mem(&[0x49, 0x39], 0x83, len);
    a.jcc(0x86, restore);
    a.bytes(&[0x48, 0x69, 0xc0]);
    a.bytes(&size.to_le_bytes());
    a.add_entries(layout, entries);
    a.mem(&[0xf6], 0x80, flags);
    a.bytes(&[crate::value::PROP_ACCESSOR as u8]);
    a.jcc(0x85, restore);
    // Compare the complete packed object word. The outer IC has
    // already been checked against the live epoch and active realm.
    a.mem(&[0x48, 0x8b], 0x8a, offset_of!(CallIc, callee) as i32);
    a.bytes(&[0x49, 0xb9]);
    a.bytes(&(crate::value::PACK_OBJ - layout.gc_data_off as u64).to_le_bytes());
    a.bytes(&[0x4c, 0x01, 0xc9]);
    a.mem(&[0x48, 0x39], 0x88, value);
    a.jcc(0x85, restore);
    for (wide, off) in [
        (false, offset_of!(CallIc, epoch)),
        (true, offset_of!(CallIc, global_env)),
    ] {
        a.mem(&[if wide { 0x49 } else { 0x41 }, 0x8b], 0x88, off as i32);
        a.mem(if wide { &[0x48, 0x39] } else { &[0x39] }, 0x8a, off as i32);
        a.jcc(0x85, restore);
    }
    a.mem(&[0xf6], 0x82, offset_of!(CallIc, direct) as i32);
    a.bytes(&[CALL_IC_NUMERIC]);
    a.jcc(0x84, restore);
    a.mem(&[0x48, 0x8b], 0x82, offset_of!(CallIc, code) as i32);
    a.bytes(&[0x41, 0x5b, 0xb9]); // pop r11, mov ecx, encoding
    a.bytes(&encoding.to_le_bytes());
    a.mem(&[0xff], 0x90, offset_of!(JitCode, numeric_entry) as i32);
    a.bytes(&[0x59, 0x85, 0xc0]); // restore outer encoding, test result
    a.jcc(0x84, miss);
    let ready = a.label();
    a.jmp(ready);
    a.bind(restore);
    a.bytes(&[0x41, 0x5b, 0x59]);
    a.jmp(miss);
    a.bind(ready);
}
