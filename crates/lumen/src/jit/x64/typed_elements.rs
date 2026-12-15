//! x64 leaf probes for numeric TypedArray operations. Misses leave the
//! operand stack and ownership untouched for the ordinary element helpers.
use super::Asm;
use crate::interpreter::{
    buffers::{ArrayBuffers, View, VIEW_COUNT},
    Interp,
};
use crate::value::TaKind::*;
use std::mem::{offset_of, size_of};

// r11 = Object, rax = exact uint32 index. Preserve r10 (stored Rc) and
// rax. On success rdx = view start, ecx = kind. The entry represents the
// whole live view including its byte offset, never an independent copy.
fn lookup(a: &mut Asm, miss: usize) {
    const BASE: usize = offset_of!(Interp, array_buffers);
    const { assert!(size_of::<View>() == 32 && VIEW_COUNT.is_power_of_two()) };
    a.bytes(&[0x4d, 0x8b, 0x84, 0x24]); // r8 = ctx.interp
    a.bytes(&(offset_of!(crate::jit::JitCtx, interp) as i32).to_le_bytes());
    a.mem(
        &[0x49, 0x8b],
        0x90,
        (BASE + offset_of!(ArrayBuffers, views)) as i32,
    );
    a.bytes(&[0x48, 0x85, 0xd2]);
    a.jcc(0x84, miss);
    a.bytes(&[0x44, 0x89, 0xd9, 0x81, 0xe1]); // ecx = object & byte mask
    a.bytes(&(((VIEW_COUNT - 1) * size_of::<View>()) as u32).to_le_bytes());
    a.bytes(&[0x48, 0x01, 0xca]); // rdx += rcx
    a.mem(&[0x4c, 0x39], 0x9a, offset_of!(View, object) as i32);
    a.jcc(0x85, miss);
    a.mem(
        &[0x41, 0x8b],
        0x88,
        (BASE + offset_of!(ArrayBuffers, epoch)) as i32,
    );
    a.mem(&[0x39], 0x8a, offset_of!(View, epoch) as i32);
    a.jcc(0x85, miss);
    a.mem(&[0x48, 0x3b], 0x82, offset_of!(View, len) as i32);
    a.jcc(0x83, miss);
    a.mem(&[0x8b], 0x8a, offset_of!(View, kind) as i32);
    a.mem(&[0x48, 0x8b], 0x92, offset_of!(View, data) as i32);
}

pub(super) fn load(a: &mut Asm, miss: usize) {
    lookup(a, miss);
    let integer = a.label();
    let number = a.label();
    // Sign/zero extend into rcx before converting to double. In particular,
    // Uint32 values with bit 31 set must stay positive.
    for (kind, op) in [
        (I8, &[0x48, 0x0f, 0xbe, 0x0c, 0x02][..]),
        (U8, &[0x0f, 0xb6, 0x0c, 0x02]),
        (I16, &[0x48, 0x0f, 0xbf, 0x0c, 0x42]),
        (U16, &[0x0f, 0xb7, 0x0c, 0x42]),
        (I32, &[0x48, 0x63, 0x0c, 0x82]),
        (U32, &[0x8b, 0x0c, 0x82]),
        (F32, &[0xf3, 0x0f, 0x5a, 0x04, 0x82]),
        (F64, &[0xf2, 0x0f, 0x10, 0x04, 0xc2]),
    ] {
        let next = a.label();
        a.bytes(&[0x83, 0xf9, kind as u8]);
        a.jcc(0x85, next);
        a.bytes(op);
        a.jmp(if matches!(kind, F32 | F64) {
            number
        } else {
            integer
        });
        a.bind(next);
    }
    a.jmp(miss);
    a.bind(integer);
    a.bytes(&[0xf2, 0x48, 0x0f, 0x2a, 0xc1]); // cvtsi2sd xmm0,rcx
    a.bind(number);
    a.bytes(&[0x66, 0x48, 0x0f, 0x7e, 0xc2, 0xb8, 4, 0, 0, 0]);
    a.store_pair_r13(0);
    a.add_sp(16);
    a.bytes(&[0xc3]); // eax = Number tag (nonzero)
}

// r10 = receiver. Consume neither the key nor the original RHS here.
// The caller handles the four stack shapes after a successful commit.
pub(super) fn emit_store(a: &mut Asm, stub: usize, body: i32) {
    a.bind(stub);
    let miss = a.label();
    let done = a.label();
    a.cmp_byte_r13(-32, 4);
    a.jcc(0x85, miss);
    a.cmp_byte_r13(-16, 4);
    a.jcc(0x85, miss);
    a.bytes(&[0xf2, 0x41, 0x0f, 0x10, 0x45, 0xe8]); // xmm0 = key
    a.bytes(&[0xf2, 0x48, 0x0f, 0x2c, 0xc0]); // cvttsd2si rax,xmm0
    a.bytes(&[0xf2, 0x48, 0x0f, 0x2a, 0xc8, 0x66, 0x0f, 0x2e, 0xc1]);
    a.jcc(0x85, miss);
    // Unordered, negative and overflow all fail the unsigned length guard.
    a.mem(&[0x4d, 0x8d], 0x9a, body);
    lookup(a, miss);
    a.bytes(&[0xf2, 0x41, 0x0f, 0x10, 0x45, 0xf8]); // xmm0 = RHS
    let int = a.label();
    let double = a.label();
    a.bytes(&[0x83, 0xf9, F64 as u8]);
    a.jcc(0x84, double);
    a.bytes(&[0x83, 0xf9, F32 as u8]);
    a.jcc(0x85, int);
    a.bytes(&[0xf2, 0x0f, 0x5a, 0xc0, 0xf3, 0x0f, 0x11, 0x04, 0x82]);
    a.jmp(done);
    a.bind(double);
    a.bytes(&[0xf2, 0x0f, 0x11, 0x04, 0xc2]);
    a.jmp(done);
    a.bind(int);
    // Truncate toward zero and store the low bits. The x86 indefinite
    // result (also exact i64::MIN) goes through JS modulo conversion.
    a.bytes(&[0xf2, 0x4c, 0x0f, 0x2c, 0xc0, 0x49, 0x83, 0xf8, 1]);
    a.jcc(0x80, miss); // cmp r8,1 overflows only at INT64_MIN
    for (signed, unsigned, op) in [
        (I8, U8, &[0x44, 0x88, 0x04, 0x02][..]),
        (I16, U16, &[0x66, 0x44, 0x89, 0x04, 0x42]),
        (I32, U32, &[0x44, 0x89, 0x04, 0x82]),
    ] {
        let store = a.label();
        let next = a.label();
        a.bytes(&[0x83, 0xf9, signed as u8]);
        a.jcc(0x84, store);
        a.bytes(&[0x83, 0xf9, unsigned as u8]);
        a.jcc(0x85, next);
        a.bind(store);
        a.bytes(op);
        a.jmp(done);
        a.bind(next);
    }
    a.bind(miss);
    a.bytes(&[0x31, 0xc0, 0xc3]);
    a.bind(done);
    a.bytes(&[0xb8, 1, 0, 0, 0, 0xc3]);
}

pub(super) fn store(
    a: &mut Asm,
    stub: usize,
    slot: Option<u16>,
    keep: bool,
    strong: i32,
    slow: usize,
) {
    if let Some(s) = slot {
        let off = i32::from(s) * 16;
        a.load_byte_r15(off);
        a.bytes(&[0x83, 0xf8, 8]);
        a.jcc(0x85, slow);
        a.mem(&[0x4d, 0x8b], 0x97, off + 8);
    } else {
        a.cmp_byte_r13(-48, 8);
        a.jcc(0x85, slow);
        a.bytes(&[0x4d, 0x8b, 0x55, 0xd8]);
        a.mem(&[0x49, 0x83], 0xba, strong);
        a.bytes(&[1]);
        a.jcc(0x86, slow);
    }
    a.bytes(&[0xe8]);
    a.rel32(stub);
    a.bytes(&[0x85, 0xc0]);
    a.jcc(0x84, slow);
    if slot.is_none() {
        a.mem(&[0x49, 0xff], 0x8a, strong);
    }
    let width = if slot.is_some() { 32 } else { 48 };
    if keep {
        a.bytes(&[0xf3, 0x41, 0x0f, 0x6f, 0x45, 0xf0]); // original RHS
        a.bytes(&[0xf3, 0x41, 0x0f, 0x7f, 0x45, (-width) as u8]);
    }
    a.add_sp(if keep { 16 - width } else { -width });
}
