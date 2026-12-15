//! Checked numeric accesses to cached, non-shared TypedArray views.
//! The cache belongs to the active interpreter. No pointer survives in
//! generated code or registers across a JS call.
use super::Asm;
use crate::{
    interpreter::{
        buffers::{Buffers, View, SLOTS},
        Interp,
    },
    jit::JitCtx,
    value::{JitLayout, TaKind},
};
use std::mem::{offset_of, size_of};

// r10 = receiver RcBox, rax = nonnegative integer index. Preserve both.
// On success rdx addresses the view's first byte, ecx contains the kind.
fn lookup(a: &mut Asm, layout: &JitLayout, miss: usize) {
    const _: () = {
        assert!(size_of::<View>() == 32);
        assert!(offset_of!(View, receiver) == 0);
        assert!(offset_of!(View, data) == 8);
        assert!(offset_of!(View, len) == 16);
        assert!(offset_of!(View, kind) == 24);
        assert!(offset_of!(View, length_epoch) == 28);
    };
    a.bytes(&[0x49, 0x8b, 0x94, 0x24]);
    a.bytes(&(offset_of!(JitCtx, interp) as i32).to_le_bytes());
    a.mem(
        &[0x48, 0x8b],
        0x92,
        (offset_of!(Interp, array_buffers) + offset_of!(Buffers, views)) as i32,
    );
    a.bytes(&[0x48, 0x85, 0xd2]);
    a.jcc(0x84, miss);
    a.mem(&[0x4d, 0x8d], 0x9a, layout.gc_data_off as i32); // r11 = Rc::as_ptr
    a.bytes(&[
        0x44, 0x89, 0xd9, 0xc1, 0xe9, 8, 0x44, 0x31, 0xd9, 0x81, 0xe1,
    ]);
    a.bytes(&(((SLOTS - 1) * 32) as u32).to_le_bytes());
    a.bytes(&[0x48, 0x01, 0xca, 0x4c, 0x39, 0x1a]); // compare full receiver identity
    a.jcc(0x85, miss);
}

pub(super) fn length(a: &mut Asm, layout: &JitLayout, miss: usize) {
    // r11 is the live Object. An empty named-property list rules out
    // shadowing the inherited length accessor.
    a.mem(
        &[0x49, 0x83],
        0xbb,
        (layout.obj_props + layout.props_entries) as i32,
    );
    a.bytes(&[0]);
    a.jcc(0x85, miss);
    lookup(a, layout, miss);
    a.bytes(&[0x48, 0xb8]);
    a.bytes(&(crate::value::proto_epoch_ptr() as usize).to_le_bytes());
    a.bytes(&[0x8b, 0x00, 0x39, 0x42, 28]); // epoch still live
    a.jcc(0x85, miss);
    a.bytes(&[
        0xf2, 0x48, 0x0f, 0x2a, 0x42, 16, 0x66, 0x48, 0x0f, 0x7e, 0xc2,
    ]);
}

fn probe(a: &mut Asm, layout: &JitLayout, miss: usize) {
    lookup(a, layout, miss);
    a.bytes(&[0x48, 0x3b, 0x42, 16]); // index < live view length
    a.jcc(0x83, miss);
    a.bytes(&[0x8b, 0x4a, 24, 0x48, 0x8b, 0x52, 8]);
}

fn kind(a: &mut Asm, k: TaKind, target: usize) {
    a.bytes(&[0x83, 0xf9, k as u8]);
    a.jcc(0x84, target);
}

pub(super) fn read(a: &mut Asm, layout: &JitLayout, miss: usize) {
    load(a, layout, 0, miss);
    a.bytes(&[0xb8, 4, 0, 0, 0, 0x66, 0x48, 0x0f, 0x7e, 0xc2]);
    a.store_pair_r13(0);
    a.add_sp(16);
    a.bytes(&[0xc3]); // eax = 4 (success)
}

// A leaf expression keeps the packed receiver in xmm[dst] and the index
// in xmm[dst+1]. Preserve the caller's helper argument and method flag
// on both exits. No call or ownership transfer can occur in this region.
pub(super) fn expression(a: &mut Asm, layout: &JitLayout, dst: u8, miss: usize) {
    let index = dst + 1;
    a.bytes(&[0xf2, 0x48, 0x0f, 0x2c, 0xc0 | index]);
    a.bytes(&[0x66, 0x48, 0x0f, 0x7e, 0xc2 | dst << 3]); // rdx = packed receiver
    a.bytes(&[0xf2, 0x48, 0x0f, 0x2a, 0xc0 | dst << 3]);
    a.bytes(&[0x66, 0x0f, 0x2e, 0xc0 | dst << 3 | index]);
    a.jcc(0x85, miss);
    a.jcc(0x8a, miss);
    let restore = a.label();
    let done = a.label();
    a.bytes(&[0x51, 0x41, 0x52]); // push rcx, r10
    a.bytes(&[0x49, 0x89, 0xd2]); // r10 = rdx
    a.bytes(&[0x49, 0xc1, 0xe2, 16, 0x49, 0xc1, 0xea, 16]);
    load(a, layout, dst, restore);
    a.bytes(&[0x41, 0x5a, 0x59]);
    a.jmp(done);
    a.bind(restore);
    a.bytes(&[0x41, 0x5a, 0x59]);
    a.jmp(miss);
    a.bind(done);
}

fn load(a: &mut Asm, layout: &JitLayout, dst: u8, miss: usize) {
    probe(a, layout, miss);
    load_kind(a, dst, Some(miss));
}

// rdx holds the base, ecx the view kind and rax the in-bounds index.
// The affine loop guard proves membership in the supported set up front.
pub(super) fn load_kind(a: &mut Asm, dst: u8, miss: Option<usize>) {
    let signed = a.label();
    let result = a.label();
    for (k, load) in [
        (TaKind::U8, &[0x0f, 0xb6, 0x04, 0x02][..]),
        (TaKind::I32, &[0x8b, 0x04, 0x82]),
        (TaKind::I8, &[0x0f, 0xbe, 0x04, 0x02]),
        (TaKind::U16, &[0x0f, 0xb7, 0x04, 0x42]),
        (TaKind::I16, &[0x0f, 0xbf, 0x04, 0x42]),
    ] {
        let next = a.label();
        a.bytes(&[0x83, 0xf9, k as u8]);
        a.jcc(0x85, next);
        a.bytes(load);
        a.jmp(signed);
        a.bind(next);
    }
    let single = a.label();
    let double = a.label();
    kind(a, TaKind::F32, single);
    kind(a, TaKind::F64, double);
    if let Some(miss) = miss {
        a.bytes(&[0x83, 0xf9, TaKind::U32 as u8]);
        a.jcc(0x85, miss);
    }
    a.bytes(&[0x8b, 0x04, 0x82, 0xf2, 0x48, 0x0f, 0x2a, 0xc0 | dst << 3]);
    a.jmp(result);
    a.bind(signed);
    a.bytes(&[0xf2, 0x0f, 0x2a, 0xc0 | dst << 3]);
    a.jmp(result);
    a.bind(single);
    a.bytes(&[0xf3, 0x0f, 0x5a, 0x04 | dst << 3, 0x82]);
    a.jmp(result);
    a.bind(double);
    a.bytes(&[0xf2, 0x0f, 0x10, 0x04 | dst << 3, 0xc2]);
    a.bind(result);
}

pub(super) fn store_stub(a: &mut Asm, layout: &JitLayout, stub: usize, local: usize) {
    a.bind(stub);
    let miss = a.label();
    let done = a.label();
    a.cmp_byte_r13(-32, 4);
    a.jcc(0x85, miss);
    a.bytes(&[0xf2, 0x49, 0x0f, 0x2c, 0x45, 0xe8]); // truncate key to i64
    a.bytes(&[
        0xf2, 0x48, 0x0f, 0x2a, 0xc0, 0x66, 0x41, 0x0f, 0x2e, 0x45, 0xe8,
    ]);
    a.jcc(0x85, miss);
    a.jcc(0x8a, miss); // unordered
                       // Local stores already validated the receiver and converted the
                       // integer key while checking for a dense array.
    a.bind(local);
    a.cmp_byte_r13(-16, 4);
    a.jcc(0x85, miss);
    a.bytes(&[0xf2, 0x41, 0x0f, 0x10, 0x45, 0xf8]); // xmm0 = rhs
    write(a, layout, miss, done);
    a.bind(done);
    a.bytes(&[0xf8, 0xc3]); // clear carry
    a.bind(miss);
    a.bytes(&[0xf9, 0xc3]);
}

// xmm0 holds a borrowed packed view, xmm1 the key and xmm2 the RHS.
// Run only after all call guards. The common writer checks the live view
// and conversion before committing. Preserve the caller's owner registers
// and helper arguments on both exits.
pub(super) fn leaf_store(a: &mut Asm, layout: &JitLayout, miss: usize) {
    let fail = a.label();
    let done = a.label();
    a.bytes(&[0x50, 0x51, 0x52, 0x41, 0x50, 0x41, 0x52, 0x41, 0x53]);
    a.bytes(&[0xf2, 0x48, 0x0f, 0x2c, 0xc1]);
    a.bytes(&[0x66, 0x49, 0x0f, 0x7e, 0xc2]);
    a.bytes(&[0x49, 0xc1, 0xe2, 16, 0x49, 0xc1, 0xea, 16]);
    a.bytes(&[0xf2, 0x48, 0x0f, 0x2a, 0xc0, 0x66, 0x0f, 0x2e, 0xc1]);
    a.jcc(0x85, fail);
    a.jcc(0x8a, fail);
    a.bytes(&[0x66, 0x0f, 0x28, 0xc2]);
    write(a, layout, fail, done);
    let restore = |a: &mut Asm| a.bytes(&[0x41, 0x5b, 0x41, 0x5a, 0x41, 0x58, 0x5a, 0x59, 0x58]);
    a.bind(fail);
    restore(a);
    a.jmp(miss);
    a.bind(done);
    restore(a);
}

fn write(a: &mut Asm, layout: &JitLayout, miss: usize, done: usize) {
    probe(a, layout, miss); // unsigned bounds reject negatives and invalid conversions
    let single = a.label();
    let double = a.label();
    let byte = a.label();
    let word = a.label();
    let dword = a.label();
    kind(a, TaKind::F32, single);
    kind(a, TaKind::F64, double);
    a.bytes(&[0xf2, 0x4c, 0x0f, 0x2c, 0xc0]); // cvttsd2si r8,xmm0
    a.bytes(&[0x49, 0xbb]);
    a.bytes(&i64::MIN.to_le_bytes());
    a.bytes(&[0x4d, 0x39, 0xd8]);
    a.jcc(0x84, miss); // NaN, infinity or overflow need the checked conversion
    kind(a, TaKind::U8, byte);
    kind(a, TaKind::I32, dword);
    kind(a, TaKind::I8, byte);
    kind(a, TaKind::U32, dword);
    kind(a, TaKind::U16, word);
    kind(a, TaKind::I16, word);
    a.jmp(miss);
    a.bind(byte);
    a.bytes(&[0x44, 0x88, 0x04, 0x02]);
    a.jmp(done);
    a.bind(word);
    a.bytes(&[0x66, 0x44, 0x89, 0x04, 0x42]);
    a.jmp(done);
    a.bind(dword);
    a.bytes(&[0x44, 0x89, 0x04, 0x82]);
    a.jmp(done);
    a.bind(single);
    a.bytes(&[0xf2, 0x0f, 0x5a, 0xc0, 0xf3, 0x0f, 0x11, 0x04, 0x82]);
    a.jmp(done);
    a.bind(double);
    a.bytes(&[0xf2, 0x0f, 0x11, 0x04, 0xc2]);
}

pub(super) fn store(a: &mut Asm, stub: usize, local: bool, keep: bool, strong: i32, miss: usize) {
    if !local {
        a.cmp_byte_r13(-48, 8);
        a.jcc(0x85, miss);
        a.bytes(&[0x4d, 0x8b, 0x55, 0xd8]);
        a.mem(&[0x49, 0x83], 0xba, strong);
        a.bytes(&[1]);
        a.jcc(0x86, miss);
    }
    a.bytes(&[0xe8]);
    a.rel32(stub);
    a.jcc(0x82, miss);
    if !local {
        a.mem(&[0x49, 0xff], 0x8a, strong);
    }
    let width = if local { 32 } else { 48 };
    if keep {
        a.load_pair_r13(-16);
        a.store_pair_r13(-width);
    }
    a.add_sp((if keep { 16 - width } else { -width }) as i8);
}
