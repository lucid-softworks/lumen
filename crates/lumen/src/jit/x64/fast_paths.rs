use super::{emit_prop_receiver, prop_probe_offsets, Asm, PropRecv};
use crate::{bytecode, value::JitLayout};

/// The call probe left the matched way in r8 and the helper argument in r10.
/// No operand is consumed until both decrements are known to be non-final.
pub(super) fn sqrt(a: &mut Asm, strong: i32, method: bool, done: usize) {
    let miss = a.label();
    a.bytes(&[0x41, 0x80, 0xb8]); // cmp byte [r8+intrinsic],sqrt
    a.bytes(&(std::mem::offset_of!(bytecode::CallIc, intrinsic) as i32).to_le_bytes());
    a.bytes(&[bytecode::INTRINSIC_MATH_SQRT]);
    a.jcc(0x85, miss);
    a.cmp_byte_r13(-16, 4);
    a.jcc(0x85, miss);
    a.bytes(&[0x49, 0x8b, 0x55, 0xe8]); // rdx=callee RcBox
    a.bytes(&[0x48, 0x83, 0xba]);
    a.bytes(&strong.to_le_bytes());
    a.bytes(&[1]);
    a.jcc(0x86, miss);
    if method {
        a.cmp_byte_r13(-48, 8);
        a.jcc(0x85, miss);
        a.bytes(&[0x49, 0x8b, 0x4d, 0xd8]); // rcx=receiver RcBox
        a.bytes(&[0x48, 0x39, 0xd1]);
        a.jcc(0x84, miss); // receiver and callee alias
        a.bytes(&[0x48, 0x83, 0xb9]);
        a.bytes(&strong.to_le_bytes());
        a.bytes(&[1]);
        a.jcc(0x86, miss);
        a.bytes(&[0x48, 0xff, 0x89]);
        a.bytes(&strong.to_le_bytes());
    }
    a.bytes(&[0x48, 0xff, 0x8a]);
    a.bytes(&strong.to_le_bytes());
    a.bytes(&[0xf2, 0x41, 0x0f, 0x51, 0x45, 0xf8]); // sqrtsd xmm0,[r13-8]
    a.add_sp(if method { -32 } else { -16 });
    a.bytes(&[0x49, 0xc7, 0x45, 0xf0, 4, 0, 0, 0]); // Number
    a.bytes(&[0xf2, 0x41, 0x0f, 0x11, 0x45, 0xf8]);
    a.jmp(done);
    a.bind(miss);
}

/// Replace a plain writable field. The stack transfers its owner to the
/// packed entry only after all descriptor, value and lifetime guards pass.
pub(super) fn store(
    a: &mut Asm,
    layout: &JitLayout,
    recv: PropRecv,
    cache: usize,
    slow: usize,
) -> bool {
    use bytecode::{IC_OFF_DEPTH, IC_OFF_RECV_SHAPE, IC_OFF_SLOT, PROP_IC_WAYS};
    let Some([body, exotic, plain, shape, _, entries, len, size, flags, value, strong]) =
        prop_probe_offsets(layout)
    else {
        return false;
    };
    if cache == 0
        || layout.entry_accessor != layout.entry_writable
        || layout.entry_accessor != layout.entry_value + 8
    {
        return false;
    }
    emit_prop_receiver(a, recv, slow);
    a.bytes(&[0x4d, 0x8d, 0x9a]); // r11=object
    a.bytes(&body.to_le_bytes());
    a.bytes(&[0x41, 0x80, 0xbb]);
    a.bytes(&exotic.to_le_bytes());
    a.bytes(&[layout.exotic_none_tag]);
    a.jcc(0x85, slow);
    a.bytes(&[0x41, 0x80, 0xbb]);
    a.bytes(&plain.to_le_bytes());
    a.bytes(&[0]);
    a.jcc(0x84, slow);
    a.bytes(&[0x41, 0x8b, 0x83]); // eax=shape
    a.bytes(&shape.to_le_bytes());
    a.bytes(&[0x49, 0xb8]);
    a.bytes(&(cache as u64).to_le_bytes());
    a.bytes(&[0xb9]);
    a.bytes(&(PROP_IC_WAYS as u32).to_le_bytes());
    let probe = a.label();
    let next = a.label();
    let hit = a.label();
    a.bind(probe);
    a.bytes(&[0x41, 0x80, 0xb8]);
    a.bytes(&IC_OFF_DEPTH.to_le_bytes());
    a.bytes(&[0]);
    a.jcc(0x85, next);
    a.bytes(&[0x41, 0x39, 0x80]);
    a.bytes(&IC_OFF_RECV_SHAPE.to_le_bytes());
    a.jcc(0x84, hit);
    a.bind(next);
    a.bytes(&[0x49, 0x81, 0xc0]);
    a.bytes(&(std::mem::size_of::<bytecode::IcState>() as i32).to_le_bytes());
    a.bytes(&[0xff, 0xc9]);
    a.jcc(0x85, probe);
    a.jmp(slow);
    a.bind(hit);
    a.bytes(&[0x45, 0x8b, 0x88]); // r9d=slot
    a.bytes(&IC_OFF_SLOT.to_le_bytes());
    a.bytes(&[0x4d, 0x39, 0x8b]);
    a.bytes(&len.to_le_bytes());
    a.jcc(0x86, slow);
    a.bytes(&[0x49, 0x8b, 0x83]);
    a.bytes(&entries.to_le_bytes());
    a.bytes(&[0x4d, 0x69, 0xc9]);
    a.bytes(&size.to_le_bytes());
    a.bytes(&[0x4c, 0x01, 0xc8]); // rax=entry
    a.bytes(&[0x0f, 0xb6, 0x90]);
    a.bytes(&flags.to_le_bytes());
    a.bytes(&[
        0x83,
        0xe2,
        (crate::value::PROP_ACCESSOR | crate::value::PROP_WRITABLE) as u8,
        0x83,
        0xfa,
        crate::value::PROP_WRITABLE as u8,
    ]);
    a.jcc(0x85, slow);
    use crate::value::{PACK_BOOL, PACK_NULL, PACK_OBJ, PACK_UNDEFINED};
    // rax is the destination entry, r8 holds the incoming packed word.
    let packed = a.label();
    let non_number = a.label();
    a.bytes(&[0x4d, 0x8b, 0x45, 0xf8]);
    a.cmp_byte_r13(-16, 4);
    a.jcc(0x85, non_number);
    a.bytes(&[0xf2, 0x41, 0x0f, 0x10, 0x45, 0xf8, 0x66, 0x0f, 0x2e, 0xc0]);
    a.jcc(0x8a, slow);
    a.jmp(packed);
    a.bind(non_number);
    for (tag, bits) in [
        (8, PACK_OBJ),
        (2, PACK_NULL),
        (0, PACK_UNDEFINED),
        (3, PACK_BOOL),
    ] {
        let next = a.label();
        a.cmp_byte_r13(-16, tag);
        a.jcc(0x85, next);
        if tag == 8 {
            a.bytes(&[0x4c, 0x89, 0xc2, 0x48, 0xc1, 0xea, 48]);
            a.jcc(0x85, slow); // pointer must fit the packed payload
            a.bytes(&[0x48, 0xba]);
            a.bytes(&bits.to_le_bytes());
            a.bytes(&[0x49, 0x09, 0xd0]);
        } else {
            a.bytes(&[0x49, 0xb8]);
            a.bytes(&bits.to_le_bytes());
            if tag == 3 {
                a.bytes(&[0x41, 0x0f, 0xb6, 0x55, 0xf1, 0x49, 0x09, 0xd0]);
            }
        }
        a.jmp(packed);
        a.bind(next);
    }
    a.jmp(slow);
    a.bind(packed);
    let store = a.label();
    a.bytes(&[0x48, 0x8b, 0x90]);
    a.bytes(&value.to_le_bytes());
    a.bytes(&[0x48, 0x89, 0xd1, 0x48, 0xc1, 0xe9, 48]); // old tag
    a.bytes(&[0x81, 0xf9]);
    a.bytes(&0x7ffdu32.to_le_bytes());
    a.jcc(0x82, store); // positive doubles and non-owning scalars
    a.bytes(&[0x81, 0xf9]);
    a.bytes(&0x7fffu32.to_le_bytes());
    a.jcc(0x86, slow); // BigInt, string, symbol
    a.bytes(&[0x81, 0xf9]);
    a.bytes(&((PACK_OBJ >> 48) as u32).to_le_bytes());
    a.jcc(0x85, store); // negative double
    a.bytes(&[0x48, 0xc1, 0xe2, 16, 0x48, 0xc1, 0xea, 16]);
    a.bytes(&[0x48, 0x83, 0xba]);
    a.bytes(&strong.to_le_bytes());
    a.bytes(&[1]);
    a.jcc(0x86, slow);
    a.bytes(&[0x48, 0xff, 0x8a]);
    a.bytes(&strong.to_le_bytes());
    a.bind(store);
    a.bytes(&[0x4c, 0x89, 0x80]);
    a.bytes(&value.to_le_bytes());
    a.add_sp(-16);
    true
}

// The call probe has already checked the live function identity. Keep the
// existing Pop in place. The discard helpers leave Undefined in the result.
pub(super) fn builtin(
    a: &mut Asm,
    pc: usize,
    argc: u16,
    discard: bool,
    done: usize,
    unwind: usize,
) {
    use bytecode::*;
    let mut emit = |id: u8, guards: &[(i32, u8)]| {
        let miss = a.label();
        a.bytes(&[0x41, 0x80, 0xb8]);
        a.bytes(&(std::mem::offset_of!(CallIc, intrinsic) as i32).to_le_bytes());
        a.bytes(&[id]);
        a.jcc(0x85, miss);
        for &(offset, tag) in guards {
            a.cmp_byte_r13(offset, tag);
            a.jcc(0x85, miss);
        }
        let packed = pc as u32 | ((id as u32) << 16) | ((argc as u32) << 24);
        a.helper_spflag(crate::jit::H_INTRINSIC, packed, unwind);
        a.jmp(done);
        a.bind(miss);
    };
    if discard {
        match argc {
            1 => {
                emit(INTRINSIC_REGEXP_EXEC_DISCARD, &[(-48, 8), (-16, 6)]);
                emit(INTRINSIC_STRING_SPLIT_DISCARD, &[(-48, 6)]);
            }
            2 => emit(INTRINSIC_STRING_REPLACE_DISCARD, &[(-64, 6)]),
            _ => {}
        }
    }
    match argc {
        0 => emit(INTRINSIC_ARRAY_POP, &[(-32, 8)]),
        1 => emit(INTRINSIC_ARRAY_PUSH, &[(-48, 8)]),
        _ => {}
    }
    if (1..=8).contains(&argc) {
        emit(INTRINSIC_FUNCTION_CALL, &[]);
    }
}

pub(super) fn update(
    a: &mut Asm,
    layout: &JitLayout,
    cache: usize,
    kind: super::UpdKind,
    slow: usize,
) -> bool {
    use super::UpdKind::*;
    let Some(offsets) = prop_probe_offsets(layout) else {
        return false;
    };
    let [_, _, _, _, _, _, _, _, flags, value, strong] = offsets;
    a.cmp_byte_r13(-16, 8);
    a.jcc(0x85, slow);
    super::numeric_call::field(a, layout, offsets, cache, Some(-16), 0, slow);
    a.bytes(&[0xf6, 0x80]);
    a.bytes(&flags.to_le_bytes());
    a.bytes(&[crate::value::PROP_WRITABLE as u8]);
    a.jcc(0x84, slow);
    a.bytes(&[0x49, 0x8b, 0x55, 0xf8, 0x48, 0x83, 0xba]);
    a.bytes(&strong.to_le_bytes());
    a.bytes(&[1]);
    a.jcc(0x86, slow);
    a.bytes(&[0x48, 0xff, 0x8a]);
    a.bytes(&strong.to_le_bytes());
    if matches!(kind, PostInc | PostDec) {
        a.bytes(&[0xf2, 0x41, 0x0f, 0x11, 0x45, 0xf8]);
    }
    a.bytes(&[0xb9, 1, 0, 0, 0, 0xf2, 0x0f, 0x2a, 0xc9]);
    let opcode = if matches!(kind, IncDiscard | PreInc | PostInc) {
        0x58
    } else {
        0x5c
    };
    a.bytes(&[0xf2, 0x0f, opcode, 0xc1, 0xf2, 0x0f, 0x11, 0x80]);
    a.bytes(&value.to_le_bytes());
    if matches!(kind, IncDiscard | DecDiscard) {
        a.add_sp(-16);
    } else {
        a.bytes(&[0x49, 0xc7, 0x45, 0xf0, 4, 0, 0, 0]);
        if matches!(kind, PreInc | PreDec) {
            a.bytes(&[0xf2, 0x41, 0x0f, 0x11, 0x45, 0xf8]);
        }
    }
    true
}
