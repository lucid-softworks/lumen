//! Numeric TypedArray leaves. The cache lives in the interpreter, never in
//! executable code. Every miss returns with the operand stack untouched.
use super::Asm;
use crate::interpreter::{
    buffers::{Buffers, View, VIEW_COUNT},
    Interp,
};
use crate::value::{JitLayout, TaKind};
use std::mem::{offset_of, size_of};

/// r10 = owned or borrowed receiver, rax = exact non-negative index.
/// Return rdx = first byte and ecx = kind, preserving rax and r10.
pub(super) fn probe(a: &mut Asm, layout: &JitLayout, miss: usize, reuse: Option<usize>) {
    const {
        assert!(size_of::<View>() == 32 && VIEW_COUNT == 64);
        assert!(offset_of!(View, receiver) == 0 && offset_of!(View, data) == 8);
        assert!(offset_of!(View, len) == 16 && offset_of!(View, kind) == 24);
    }
    a.bytes(&[0x49, 0x8d, 0x8a]); // rcx = Rc::as_ptr
    a.bytes(&(layout.gc_data_off as i32).to_le_bytes());
    // Match Buffers::remember. Collisions are always misses.
    a.bytes(&[0x49, 0x89, 0xc8, 0x49, 0xc1, 0xe8, 4]); // r8 = rcx >> 4
    a.bytes(&[0x4d, 0x89, 0xc1, 0x49, 0xc1, 0xe9, 8]); // r9 = rcx >> 12
    a.bytes(&[0x4d, 0x31, 0xc8, 0x41, 0x83, 0xe0, 63, 0x49, 0xc1, 0xe0, 6]);
    a.bytes(&[0x49, 0x8b, 0x94, 0x24]);
    a.bytes(&(offset_of!(crate::jit::JitCtx, interp) as i32).to_le_bytes());
    a.bytes(&[0x4c, 0x03, 0x82]); // r8 += interp.array_buffers.views
    a.bytes(
        &((offset_of!(Interp, array_buffers) + offset_of!(Buffers, views)) as i32).to_le_bytes(),
    );
    let hit = a.label();
    a.bytes(&[0x49, 0x39, 0x08]);
    a.jcc(0x84, hit);
    a.bytes(&[0x49, 0x83, 0xc0, 32, 0x49, 0x39, 0x08]);
    a.jcc(0x85, miss);
    if let Some(entry) = reuse {
        // Prior successful access left the live view in r8. Even within a
        // single block the next key needs its own conversion and bounds guard.
        a.jmp(hit);
        a.bind(entry);
        index(a, miss);
    }
    a.bind(hit);
    a.bytes(&[0x49, 0x3b, 0x40, 16]); // cmp rax, [r8+len]
    a.jcc(0x83, miss);
    a.bytes(&[0x49, 0x8b, 0x50, 8, 0x41, 0x0f, 0xb6, 0x48, 24]);
}

fn kind(a: &mut Asm, k: TaKind, target: usize) {
    a.bytes(&[0x83, 0xf9, k as u8]);
    a.jcc(0x84, target);
}

pub(super) fn read(a: &mut Asm, layout: &JitLayout, miss: usize) {
    load(a, layout, miss, None);
    a.bytes(&[0xb8, 4, 0, 0, 0, 0x66, 0x48, 0x0f, 0x7e, 0xc2]);
    a.store_pair_r13(0);
    a.add_sp(16);
    a.bytes(&[0xb8, 1, 0, 0, 0, 0xc3]);
}

/// Numeric-only entry. xmm0 holds the index and then the result. Preserve
/// xmm1..4 so this can appear anywhere inside a numeric expression.
pub(super) fn scalar_read(a: &mut Asm, (stub, reuse): (usize, usize), layout: &JitLayout) {
    a.bind(stub);
    let miss = a.label();
    index(a, miss);
    load(a, layout, miss, Some(reuse));
    finish(a, miss);
}

fn load(a: &mut Asm, layout: &JitLayout, miss: usize, reuse: Option<usize>) {
    probe(a, layout, miss, reuse);
    let done = a.label();
    let signed = a.label();
    let float = a.label();
    let double = a.label();
    let unsigned = a.label();
    kind(a, TaKind::F32, float);
    kind(a, TaKind::F64, double);
    kind(a, TaKind::I32, signed);
    kind(a, TaKind::U32, unsigned);
    let convert = a.label();
    for (k, opcode, sib) in [
        (TaKind::I8, 0xbe, 2),
        (TaKind::U8, 0xb6, 2),
        (TaKind::U8Clamped, 0xb6, 2),
        (TaKind::I16, 0xbf, 0x42),
        (TaKind::U16, 0xb7, 0x42),
    ] {
        let next = a.label();
        a.bytes(&[0x83, 0xf9, k as u8]);
        a.jcc(0x85, next);
        a.bytes(&[0x0f, opcode, 0x0c, sib]); // movsx/zx ecx,[rdx+rax*width]
        a.jmp(convert);
        a.bind(next);
    }
    a.jmp(miss);
    a.bind(signed);
    a.bytes(&[0x8b, 0x0c, 0x82]);
    a.bind(convert);
    a.bytes(&[0xf2, 0x0f, 0x2a, 0xc1]); // cvtsi2sd xmm0,ecx
    a.jmp(done);
    a.bind(unsigned);
    a.bytes(&[0x8b, 0x0c, 0x82, 0xf2, 0x48, 0x0f, 0x2a, 0xc1]);
    a.jmp(done);
    a.bind(float);
    a.bytes(&[0xf3, 0x0f, 0x5a, 0x04, 0x82]); // cvtss2sd xmm0,[rdx+rax*4]
    a.jmp(done);
    a.bind(double);
    a.bytes(&[0xf2, 0x0f, 0x10, 0x04, 0xc2]);
    a.bind(done);
}

fn index(a: &mut Asm, miss: usize) {
    a.bytes(&[0xf2, 0x48, 0x0f, 0x2c, 0xc0, 0x48, 0x85, 0xc0]);
    a.jcc(0x88, miss); // includes invalid conversion (NaN, overflow)
    a.bytes(&[0xf2, 0x48, 0x0f, 0x2a, 0xe8, 0x66, 0x0f, 0x2e, 0xc5]);
    a.jcc(0x85, miss);
}

pub(super) fn store(
    a: &mut Asm,
    (stub, borrowed, registers, reuse): (usize, usize, usize, usize),
    layout: &JitLayout,
    strong: i32,
) {
    a.bind(stub);
    let miss = a.label();
    a.cmp_byte_r13(-48, 8);
    a.jcc(0x85, miss);
    a.bytes(&[0x4d, 0x8b, 0x55, 0xd8, 0x49, 0x83, 0xba]);
    a.bytes(&strong.to_le_bytes());
    a.bytes(&[1]);
    a.jcc(0x86, miss);
    a.bind(borrowed);
    a.cmp_byte_r13(-32, 4);
    a.jcc(0x85, miss);
    a.cmp_byte_r13(-16, 4);
    a.jcc(0x85, miss);
    a.bytes(&[0xf2, 0x41, 0x0f, 0x10, 0x45, 0xe8]); // xmm0 = key
    a.bytes(&[0xf2, 0x41, 0x0f, 0x10, 0x55, 0xf8]); // xmm2 = assignment value
    a.bind(registers);
    index(a, miss);
    probe(a, layout, miss, Some(reuse));
    let done = a.label();
    let float = a.label();
    let double = a.label();
    let word = a.label();
    let byte = a.label();
    let half = a.label();
    kind(a, TaKind::F32, float);
    kind(a, TaKind::F64, double);
    // Truncate to i64 then keep the low bits. The indefinite conversion
    // sentinel (including valid i64::MIN) must use JS modulo conversion.
    a.bytes(&[0xf2, 0x4c, 0x0f, 0x2c, 0xda, 0x49, 0x83, 0xfb, 1]);
    a.jcc(0x80, miss); // sub 1 overflows iff r11 == i64::MIN
    kind(a, TaKind::I32, word);
    kind(a, TaKind::U32, word);
    kind(a, TaKind::I16, half);
    kind(a, TaKind::U16, half);
    kind(a, TaKind::I8, byte);
    kind(a, TaKind::U8, byte);
    a.jmp(miss);
    a.bind(word);
    a.bytes(&[0x44, 0x89, 0x1c, 0x82]);
    a.jmp(done);
    a.bind(half);
    a.bytes(&[0x66, 0x44, 0x89, 0x1c, 0x42]);
    a.jmp(done);
    a.bind(byte);
    a.bytes(&[0x44, 0x88, 0x1c, 0x02]);
    a.jmp(done);
    a.bind(float);
    a.bytes(&[0xf2, 0x0f, 0x5a, 0xc2, 0xf3, 0x0f, 0x11, 0x04, 0x82]);
    a.jmp(done);
    a.bind(double);
    a.bytes(&[0xf2, 0x0f, 0x11, 0x14, 0xc2]);
    a.bind(done);
    finish(a, miss);
}

fn finish(a: &mut Asm, miss: usize) {
    a.bytes(&[0xb8, 1, 0, 0, 0, 0xc3]);
    a.bind(miss);
    a.bytes(&[0x31, 0xc0, 0xc3]);
}
