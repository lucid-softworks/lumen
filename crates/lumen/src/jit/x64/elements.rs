//! Shared dense read for local and stack receivers. The leaf accepts an
//! object in r10 and a double index in xmm0. It replaces the operands at
//! r13 only after checking bounds, holes and descriptor flags.
use super::{emit_cloned_prop, prop_probe_offsets, Asm};
use crate::value::JitLayout;

pub(super) fn read(
    a: &mut Asm,
    stub: usize,
    slot: Option<u16>,
    method: bool,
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
        a.bytes(&[0x4d, 0x8b, 0x55, 0xe8]);
    }
    // Computed calls keep the original receiver below the callee, even
    // when the stack owns its last reference. Only replace the numeric key.
    let consume_receiver = slot.is_none() && !method;
    if consume_receiver {
        a.bytes(&[0x49, 0x83, 0xba]);
        a.bytes(&strong.to_le_bytes());
        a.bytes(&[1]);
        a.jcc(0x86, slow);
    }
    a.bytes(&[0xf2, 0x41, 0x0f, 0x10, 0x45, 0xf8]);
    let width = if consume_receiver { 32 } else { 16 };
    a.add_sp(-width);
    a.bytes(&[0xe8]);
    a.rel32(stub);
    let miss = a.label();
    a.bytes(&[0x85, 0xc0]);
    a.jcc(0x84, miss);
    if consume_receiver {
        a.bytes(&[0x49, 0xff, 0x8a]);
        a.bytes(&strong.to_le_bytes());
    }
    a.jmp(done);
    a.bind(miss);
    a.add_sp(width);
}

pub(super) fn emit(a: &mut Asm, stub: usize, layout: &JitLayout) {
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
    super::typed::read(a, layout, miss);
    a.bind(miss);
    a.bytes(&[0x31, 0xc0, 0xc3]);
}

// Consume an object-valued data property and a pure index without
// materializing either operand. The original owner keeps the receiver
// rooted through the non-calling dense/typed probe. A computed method
// acquires its receiver only once lookup has succeeded.
pub(super) fn borrowed(
    a: &mut Asm,
    source: &super::Source<'_>,
    layout: &JitLayout,
    pcs: &[usize],
    pc: usize,
    stub: &mut Option<usize>,
    retry: usize,
) -> bool {
    use super::{Op, PropRecv};
    let [Op::GetPropThis(..) | Op::GetPropLocal(..), index, op @ (Op::GetElem | Op::GetMethodElem), _, ..] =
        &source.jit_ops()[pc..]
    else {
        return false;
    };
    let Some([.., strong]) = prop_probe_offsets(layout) else {
        return false;
    };
    match *index {
        Op::LoadLocal(s) => {
            let off = i32::from(s) * 16;
            a.mem(&[0x41, 0x80], 0xbf, off);
            a.bytes(&[4]);
            a.jcc(0x85, retry);
            a.mem(&[0xf2, 0x41, 0x0f, 0x10], 0x87, off + 8);
            super::predicates::unpack_object(a, retry);
        }
        Op::Const(k) => {
            let Some(bits) = source.jit_const_num(k) else {
                return false;
            };
            super::numeric_loop::constant(a, 0, bits);
            super::predicates::unpack_object(a, retry);
        }
        Op::GetPropThis(..) | Op::GetPropLocal(..) => {
            let site = source.site(pc + 1);
            if site.preferred.is_none() && site.own_pair.is_none() {
                return false;
            }
            let recv = match *index {
                Op::GetPropLocal(s, ..) => PropRecv::Slot(s),
                _ => PropRecv::This,
            };
            super::predicates::unpack_object(a, retry);
            a.bytes(&[0x66, 0x49, 0x0f, 0x6e, 0xda]); // xmm3 = borrowed receiver
            if !super::emit_site_word(a, layout, site, Some(recv), retry) {
                a.jmp(retry);
                return true;
            }
            a.bytes(&[0x66, 0x48, 0x0f, 0x6e, 0xc2]); // xmm0 = packed key
                                                      // Packed tags and numeric NaNs both fail the index check.
            a.bytes(&[0x66, 0x49, 0x0f, 0x7e, 0xda]);
        }
        _ => return false,
    }
    let method = matches!(op, Op::GetMethodElem);
    if method {
        a.add_sp(16);
    }
    let entry = *stub.get_or_insert_with(|| a.label());
    a.bytes(&[0xe8]);
    a.rel32(entry);
    a.bytes(&[0x85, 0xc0]);
    if method {
        let hit = a.label();
        a.jcc(0x85, hit);
        a.add_sp(-16);
        a.jmp(retry);
        a.bind(hit);
        a.bytes(&[0x4c, 0x89, 0xd2, 0xb8, 8, 0, 0, 0]);
        a.inc_strong_rdx(strong);
        a.store_pair_r13(-32);
    } else {
        a.jcc(0x84, retry);
    }
    a.jmp(pcs[pc + 3]);
    true
}
