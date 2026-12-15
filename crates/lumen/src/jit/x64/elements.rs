//! Shared dense read for local and stack receivers. The leaf accepts an
//! object in r10 and a double index in xmm0. It replaces the operands at
//! r13 only after checking bounds, holes and descriptor flags.
use super::{emit_cloned_prop, prop_probe_offsets, Asm};
use crate::value::JitLayout;

pub(super) fn read(
    a: &mut Asm,
    stub: usize,
    slot: Option<u16>,
    strong: i32,
    slow: usize,
    done: usize,
) {
    a.cmp_byte_r13(-16, 4);
    a.jcc(0x85, slow);
    if let Some(s) = slot {
        let off = i32::from(s) * 16;
        a.load_byte_r15(off);
        a.bytes(&[0x83, 0xf8, 8]);
        a.jcc(0x85, slow);
        a.bytes(&[0x4d, 0x8b, 0x97]);
        a.bytes(&(off + 8).to_le_bytes());
    } else {
        a.cmp_byte_r13(-32, 8);
        a.jcc(0x85, slow);
        a.bytes(&[0x4d, 0x8b, 0x55, 0xe8, 0x49, 0x83, 0xba]);
        a.bytes(&strong.to_le_bytes());
        a.bytes(&[1]);
        a.jcc(0x86, slow);
    }
    a.bytes(&[0xf2, 0x41, 0x0f, 0x10, 0x45, 0xf8]);
    let width = if slot.is_some() { 16 } else { 32 };
    a.add_sp(-width);
    a.bytes(&[0xe8]);
    a.rel32(stub);
    let miss = a.label();
    a.bytes(&[0x85, 0xc0]);
    a.jcc(0x84, miss);
    if slot.is_none() {
        a.bytes(&[0x49, 0xff, 0x8a]);
        a.bytes(&strong.to_le_bytes());
    }
    a.jmp(done);
    a.bind(miss);
    a.add_sp(width);
}

pub(super) fn emit(a: &mut Asm, stub: usize, layout: &JitLayout, views: usize) {
    a.bind(stub);
    let [body, exotic, plain, _, _, entries, len, size, _, value, strong] =
        prop_probe_offsets(layout).unwrap();
    let miss = a.label();
    let typed = a.label();
    let classic = a.label();
    let inline = a.label();
    let packed = a.label();
    let load = a.label();
    let offset = |a: &mut Asm, off: usize| a.bytes(&(off as i32).to_le_bytes());
    // Unsigned bounds also reject NaN, infinities and cvttsd2si overflow.
    a.bytes(&[
        0xf2, 0x48, 0x0f, 0x2c, 0xc0, 0xb9, 0xfe, 0xff, 0xff, 0xff, 0x48, 0x39, 0xc8,
    ]);
    a.jcc(0x87, miss);
    a.bytes(&[0xf2, 0x48, 0x0f, 0x2a, 0xc8, 0x66, 0x0f, 0x2e, 0xc1]);
    a.jcc(0x85, miss);
    a.bytes(&[0x4d, 0x8d, 0x9a]);
    a.bytes(&body.to_le_bytes());
    a.bytes(&[0x41, 0x80, 0xbb]);
    a.bytes(&plain.to_le_bytes());
    a.bytes(&[0]);
    a.jcc(0x84, typed);
    a.bytes(&[0x41, 0x0f, 0xb6, 0x8b]);
    a.bytes(&exotic.to_le_bytes());
    let ordinary = a.label();
    a.bytes(&[0x83, 0xf9, layout.exotic_none_tag]);
    a.jcc(0x84, ordinary);
    a.bytes(&[0x83, 0xf9, layout.exotic_array_tag]);
    a.jcc(0x85, miss);
    a.bind(ordinary);
    a.bytes(&[0x49, 0x8b, 0x93]);
    offset(a, layout.obj_props + layout.props_elems);
    a.bytes(&[0x48, 0x85, 0xd2]);
    a.jcc(0x84, miss);
    a.bytes(&[0x48, 0x8b, 0x8a]);
    offset(a, layout.dense_packed);
    a.bytes(&[0x48, 0x85, 0xc9]);
    a.jcc(0x84, inline);
    a.bytes(&[0x48, 0x3b, 0x81]);
    offset(a, layout.vec_len_off);
    a.jcc(0x83, miss);
    a.bytes(&[0x48, 0x8b, 0x89]);
    offset(a, layout.vec_ptr_off);
    a.jmp(packed);
    a.bind(inline);
    a.bytes(&[0x0f, 0xb6, 0x8a]);
    offset(a, layout.dense_inline_len);
    a.bytes(&[0x85, 0xc9]);
    a.jcc(0x84, classic);
    a.bytes(&[0x48, 0x39, 0xc8]);
    a.jcc(0x83, miss);
    a.bytes(&[0x48, 0x8d, 0x8a]);
    offset(a, layout.dense_inline_slots);
    a.bind(packed);
    a.bytes(&[0x48, 0x69, 0xc0]);
    offset(a, layout.property_size);
    a.bytes(&[0x48, 0x01, 0xc8]);
    a.jmp(load);
    a.bind(classic);
    a.bytes(&[0x48, 0x3b, 0x82]);
    offset(a, layout.dense_elems + layout.vec_len_off);
    a.jcc(0x83, miss);
    a.bytes(&[0x48, 0x8b, 0x8a]);
    offset(a, layout.dense_elems + layout.vec_ptr_off);
    a.bytes(&[0x8b, 0x04, 0x81, 0x49, 0x3b, 0x83]);
    a.bytes(&len.to_le_bytes());
    a.jcc(0x83, miss);
    a.bytes(&[0x48, 0x69, 0xc0]);
    a.bytes(&size.to_le_bytes());
    a.add_entries(layout, entries);
    a.bytes(&[0x48, 0x05]);
    a.bytes(&(value - layout.property_value as i32).to_le_bytes());
    a.bind(load);
    // Holes must perform prototype lookup. r10 stays live through decoding.
    a.bytes(&[0x66, 0x81, 0xb8]);
    offset(a, layout.property_value + 6);
    a.bytes(&((crate::value::PACK_EMPTY >> 48) as u16).to_le_bytes());
    a.jcc(0x84, miss);
    emit_cloned_prop(
        a,
        layout.property_meta as i32,
        layout.property_value as i32,
        strong,
        miss,
    );
    a.bytes(&[0xb8, 1, 0, 0, 0, 0xc3]);
    a.bind(typed);
    integer_address(a, views, miss);
    // r9d is the width, rcx includes the selected entry offset.
    let wide = a.label();
    let dword = a.label();
    let number = a.label();
    a.bytes(&[0x41, 0x83, 0xf9, 1]);
    a.jcc(0x85, wide);
    a.bytes(&[0x0f, 0xb6, 0x04, 0x02]); // movzx eax,byte [rdx+rax]
    signed_load(a, views, number, &[0x48, 0x0f, 0xbe, 0xc0]); // movsx rax,al
    a.bind(wide);
    a.bytes(&[0x41, 0x83, 0xf9, 2]);
    a.jcc(0x85, dword);
    a.bytes(&[0x0f, 0xb7, 0x04, 0x42]); // movzx eax,word [rdx+rax*2]
    signed_load(a, views, number, &[0x48, 0x0f, 0xbf, 0xc0]); // movsx rax,ax
    a.bind(dword);
    a.bytes(&[0x8b, 0x04, 0x82]); // mov eax,[rdx+rax*4]
    signed_load(a, views, number, &[0x48, 0x63, 0xc0]); // movsxd rax,eax
    a.bind(number);
    a.bytes(&[0xf2, 0x48, 0x0f, 0x2a, 0xc0]); // cvtsi2sd xmm0,rax
    a.bytes(&[0xb8, 4, 0, 0, 0, 0x31, 0xd2]);
    a.store_pair_r13(0);
    a.bytes(&[0xf2, 0x41, 0x0f, 0x11, 0x45, 8]);
    a.add_sp(16);
    a.bytes(&[0xc3]);
    a.bind(miss);
    a.bytes(&[0x31, 0xc0, 0xc3]);
}

/// r11 is the Object address and rax an exact unsigned element index.
/// The view belongs to this interpreter. No call intervenes before access.
pub(super) fn integer_address(a: &mut Asm, views: usize, miss: usize) {
    use crate::interpreter::buffers::IntegerView;
    use std::mem::{offset_of, size_of};
    let view = views;
    let hit = a.label();
    a.bytes(&[0x49, 0x8b, 0x4c, 0x24, 0x48]); // rcx = interp
    a.mem(
        &[0x4c, 0x3b],
        0x99,
        (view + offset_of!(IntegerView, object)) as i32,
    );
    a.jcc(0x84, hit);
    const _: () = assert!(size_of::<IntegerView>() < 128);
    a.bytes(&[0x48, 0x83, 0xc1, size_of::<IntegerView>() as u8]);
    a.mem(
        &[0x4c, 0x3b],
        0x99,
        (view + offset_of!(IntegerView, object)) as i32,
    );
    a.jcc(0x85, miss);
    a.bind(hit);
    a.mem(
        &[0x48, 0x3b],
        0x81,
        (view + offset_of!(IntegerView, len)) as i32,
    );
    a.jcc(0x83, miss);
    a.mem(
        &[0x44, 0x0f, 0xb6],
        0x89,
        (view + offset_of!(IntegerView, width)) as i32,
    );
    a.mem(
        &[0x48, 0x8b],
        0x91,
        (view + offset_of!(IntegerView, data)) as i32,
    );
}

fn signed_load(a: &mut Asm, views: usize, number: usize, extend: &[u8]) {
    use crate::interpreter::buffers::IntegerView;
    a.mem(
        &[0x80],
        0xb9,
        (views + std::mem::offset_of!(IntegerView, signed)) as i32,
    );
    a.bytes(&[0]);
    a.jcc(0x84, number);
    a.bytes(extend);
    a.jmp(number);
}

/// Stack receiver form of the local integer store. The receiver owner
/// remains on the operand stack until all guards have succeeded.
pub(super) fn stack_store(
    a: &mut Asm,
    stub: &mut Option<usize>,
    layout: &JitLayout,
    keep: bool,
    slow: usize,
) {
    a.cmp_byte_r13(-48, 8);
    a.jcc(0x85, slow);
    a.cmp_byte_r13(-32, 4);
    a.jcc(0x85, slow);
    a.bytes(&[0x4d, 0x8b, 0x55, 0xd8]); // r10=receiver
    a.mem(&[0x49, 0x83], 0xba, layout.rc_strong_off as i32);
    a.bytes(&[1]);
    a.jcc(0x86, slow);
    a.mem(&[0x4d, 0x8d], 0x9a, layout.obj_from_rc as i32);
    a.bytes(&[0xf2, 0x49, 0x0f, 0x2c, 0x45, 0xe8]); // rax=integer key
    a.bytes(&[0xf2, 0x48, 0x0f, 0x2a, 0xc0]);
    a.bytes(&[0x66, 0x41, 0x0f, 0x2e, 0x45, 0xe8]);
    a.jcc(0x8a, slow);
    a.jcc(0x85, slow);
    // Unsigned comparison with the live length rejects negatives and
    // conversion overflow. The stub preserves r10 and the original RHS.
    call_store(a, stub, slow);
    a.mem(&[0x49, 0xff], 0x8a, layout.rc_strong_off as i32);
    if keep {
        a.load_pair_r13(-16);
        a.store_pair_r13(-48);
        a.add_sp(-32);
    } else {
        a.add_sp(-48);
    }
}

pub(super) fn call_store(a: &mut Asm, stub: &mut Option<usize>, slow: usize) {
    let entry = *stub.get_or_insert_with(|| a.label());
    a.bytes(&[0xe8]);
    a.rel32(entry);
    a.jcc(0x82, slow);
}

/// rax=index, r11=object. Return carry set without effects on failure.
/// A successful store returns the unconverted assignment result in xmm1.
pub(super) fn emit_store(a: &mut Asm, stub: usize, views: usize) {
    use crate::interpreter::buffers::IntegerView;
    let slow = a.label();
    let stored = a.label();
    let byte = a.label();
    let normal = a.label();
    a.bind(stub);
    a.cmp_byte_r13(-16, 4);
    a.jcc(0x85, slow);
    integer_address(a, views, slow);
    a.bytes(&[0xf2, 0x41, 0x0f, 0x10, 0x4d, 0xf8]); // xmm1 = original RHS
    a.mem(
        &[0x80],
        0xb9,
        (views + std::mem::offset_of!(IntegerView, clamped)) as i32,
    );
    a.bytes(&[0]);
    if std::is_x86_feature_detected!("sse4.1") {
        a.jcc(0x84, normal);
        // ToUint8Clamp selects zero on unordered comparison. Round ties
        // to even explicitly, independently of the host rounding mode.
        a.bytes(&[0x66, 0x0f, 0x28, 0xc1]); // movapd xmm0,xmm1
        a.bytes(&[0x66, 0x0f, 0x57, 0xd2]); // xorpd xmm2,xmm2
        a.bytes(&[0xf2, 0x0f, 0x5f, 0xc2]); // maxsd xmm0,xmm2
        a.bytes(&[0xb9, 255, 0, 0, 0]);
        a.bytes(&[0xf2, 0x0f, 0x2a, 0xd1]); // cvtsi2sd xmm2,ecx
        a.bytes(&[0xf2, 0x0f, 0x5d, 0xc2]); // minsd xmm0,xmm2
        a.bytes(&[0x66, 0x0f, 0x3a, 0x0b, 0xc0, 8]); // roundsd xmm0,xmm0,nearest
        a.bytes(&[0xf2, 0x0f, 0x2c, 0xc8]);
        a.jmp(byte);
    } else {
        a.jcc(0x85, slow);
    }
    a.bind(normal);
    // Signed and unsigned integer views store the same low bits.
    // cvttsd2si returns i64::MIN for out-of-range inputs and NaN.
    // They can have nonzero low bits after JS conversion, so retry.
    a.bytes(&[0xf2, 0x48, 0x0f, 0x2c, 0xc9]); // cvttsd2si rcx,xmm1
    a.bytes(&[0x49, 0x89, 0xc8, 0x49, 0xf7, 0xd8]); // neg detects i64::MIN
    a.jcc(0x80, slow);
    let wide = a.label();
    let dword = a.label();
    a.bytes(&[0x41, 0x83, 0xf9, 1]);
    a.jcc(0x85, wide);
    a.bind(byte);
    a.bytes(&[0x88, 0x0c, 0x02]);
    a.jmp(stored);
    a.bind(wide);
    a.bytes(&[0x41, 0x83, 0xf9, 2]);
    a.jcc(0x85, dword);
    a.bytes(&[0x66, 0x89, 0x0c, 0x42]);
    a.jmp(stored);
    a.bind(dword);
    a.bytes(&[0x89, 0x0c, 0x82]);
    a.bind(stored);
    a.bytes(&[0xf8, 0xc3]);
    a.bind(slow);
    a.bytes(&[0xf9, 0xc3]);
}
