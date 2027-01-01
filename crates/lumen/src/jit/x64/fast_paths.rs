use super::{emit_prop_receiver, prop_probe_offsets, Asm, PropRecv};
use crate::{bytecode, value::JitLayout};

/// The call probe left the matched way in r8 and the helper argument in r10.
/// No operand is consumed until both decrements are known to be non-final.
pub(super) fn math(
    a: &mut Asm,
    argc: u16,
    strong: i32,
    interp: &crate::interpreter::InterpLayout,
    method: bool,
    done: usize,
) {
    use super::scalar::calls;
    if !interp.valid
        || [interp.depth, interp.gc_tick, interp.pending_tail]
            .iter()
            .any(|&n| i32::try_from(n).is_err())
    {
        return;
    }
    let miss = a.label();
    let ready = a.label();
    // The IC probe checked the live function, generation and realm.
    // Select by actual native entry, including when called through an alias.
    let native = std::mem::offset_of!(bytecode::CallIc, native) as i32;
    a.mem(&[0x49, 0x8b], 0x80, native);
    if argc == 2 {
        let imul = a.label();
        a.bytes(&[0x48, 0xb9]);
        a.bytes(&(crate::builtins::nf_math_max as *const () as usize).to_le_bytes());
        a.bytes(&[0x48, 0x39, 0xc8]);
        a.jcc(0x85, imul);
        for (offset, reg) in [(-32i32, 0u8), (-16, 1)] {
            a.cmp_byte_r13(offset, 4);
            a.jcc(0x85, miss);
            a.mem(&[0xf2, 0x41, 0x0f, 0x10], 0x85 | reg << 3, offset + 8);
        }
        let differ = a.label();
        a.bytes(&[0x66, 0x0f, 0x2e, 0xc1]); // ucomisd xmm0,xmm1
        a.jcc(0x8a, miss); // NaN
        a.jcc(0x85, differ);
        // Equal operands differ only in the sign of zero, and +0 wins.
        a.bytes(&[0x66, 0x0f, 0x54, 0xc1]); // andpd xmm0,xmm1
        a.jmp(ready);
        a.bind(differ);
        a.bytes(&[0xf2, 0x0f, 0x5f, 0xc1]); // maxsd xmm0,xmm1
        a.jmp(ready);
        a.bind(imul);
        a.bytes(&[0x48, 0xb9]);
        a.bytes(&(crate::builtins::nf_math_imul as *const () as usize).to_le_bytes());
        a.bytes(&[0x48, 0x39, 0xc8]);
        a.jcc(0x85, miss);
        for (offset, reg) in [(-32i32, 0u8), (-16, 1)] {
            a.cmp_byte_r13(offset, 4);
            a.jcc(0x85, miss);
            // Truncate into i64 so unsigned 32-bit inputs work too.
            // CVTTSD2SI gives i64::MIN for NaN and out-of-range values.
            // Only that sentinel overflows when subtracting one.
            a.mem(&[0xf2, 0x49, 0x0f, 0x2c], 0x85 | reg << 3, offset + 8);
            a.bytes(&[0x48, 0x83, 0xf8 | reg, 1]);
            a.jcc(0x80, miss);
        }
        a.bytes(&[0x0f, 0xaf, 0xc1]); // imul eax,ecx
        a.bytes(&[0xf2, 0x0f, 0x2a, 0xc0]); // cvtsi2sd xmm0,eax
    } else {
        debug_assert_eq!(argc, 1);
        unary_math(a, ready, miss);
    }
    let callee = -(i32::from(argc) + 1) * 16;
    let receiver = callee - 16;
    a.bind(ready);
    calls::poll(a, interp, 1, miss);
    a.mem(&[0x49, 0x83], 0xbb, interp.pending_tail as i32);
    a.bytes(&[0]);
    a.jcc(0x85, miss);
    a.mem(&[0x49, 0x8b], 0x95, callee + 8); // rdx=callee RcBox
    a.bytes(&[0x48, 0x83, 0xba]);
    a.bytes(&strong.to_le_bytes());
    a.bytes(&[1]);
    a.jcc(0x86, miss);
    if method {
        let trivial = a.label();
        a.cmp_byte_r13(receiver, 0);
        a.jcc(0x84, trivial);
        a.cmp_byte_r13(receiver, 8);
        a.jcc(0x85, miss);
        a.mem(&[0x49, 0x8b], 0x8d, receiver + 8); // rcx=receiver RcBox
        a.bytes(&[0x48, 0x39, 0xd1]);
        a.jcc(0x84, miss); // receiver and callee alias
        a.bytes(&[0x48, 0x83, 0xb9]);
        a.bytes(&strong.to_le_bytes());
        a.bytes(&[1]);
        a.jcc(0x86, miss);
        a.bytes(&[0x48, 0xff, 0x89]);
        a.bytes(&strong.to_le_bytes());
        a.bind(trivial);
    }
    calls::commit(a, interp, 1);
    a.bytes(&[0x48, 0xff, 0x8a]);
    a.bytes(&strong.to_le_bytes());
    a.add_sp((if method { callee } else { callee + 16 }) as i8);
    a.bytes(&[0x49, 0xc7, 0x45, 0xf0, 4, 0, 0, 0]); // Number
    a.bytes(&[0xf2, 0x41, 0x0f, 0x11, 0x45, 0xf8]);
    a.jmp(done);
    a.bind(miss);
}

fn unary_math(a: &mut Asm, ready: usize, miss: usize) {
    {
        if std::is_x86_feature_detected!("sse4.1") {
            let next = a.label();
            a.bytes(&[0x48, 0xb9]);
            a.bytes(&(crate::builtins::nf_math_floor as *const () as usize).to_le_bytes());
            a.bytes(&[0x48, 0x39, 0xc8]);
            a.jcc(0x85, next);
            a.cmp_byte_r13(-16, 4);
            a.jcc(0x85, miss);
            a.bytes(&[0x66, 0x41, 0x0f, 0x3a, 0x0b, 0x45, 0xf8, 9]); // roundsd down
            a.jmp(ready);
            a.bind(next);
        }
        let next = a.label();
        a.bytes(&[0x48, 0xb9]);
        a.bytes(&(crate::builtins::nf_math_abs as *const () as usize).to_le_bytes());
        a.bytes(&[0x48, 0x39, 0xc8]);
        a.jcc(0x85, next);
        a.cmp_byte_r13(-16, 4);
        a.jcc(0x85, miss);
        a.bytes(&[0xf2, 0x41, 0x0f, 0x10, 0x45, 0xf8]);
        a.bytes(&[0x66, 0x0f, 0x73, 0xf0, 1, 0x66, 0x0f, 0x73, 0xd0, 1]); // clear sign
        a.jmp(ready);
        a.bind(next);
    }
    a.bytes(&[0x48, 0xb9]);
    a.bytes(&(crate::builtins::nf_math_sqrt as *const () as usize).to_le_bytes());
    a.bytes(&[0x48, 0x39, 0xc8]);
    a.jcc(0x85, miss);
    a.cmp_byte_r13(-16, 4);
    a.jcc(0x85, miss);
    a.bytes(&[0xf2, 0x41, 0x0f, 0x51, 0x45, 0xf8]); // sqrtsd
}

pub(super) fn random(
    a: &mut Asm,
    strong: i32,
    method: bool,
    interp: &crate::interpreter::InterpLayout,
    done: usize,
) {
    let (Ok(depth), Ok(tick)) = (i32::try_from(interp.depth), i32::try_from(interp.gc_tick)) else {
        return;
    };
    let miss = a.label();
    let intrinsic = std::mem::offset_of!(bytecode::CallIc, intrinsic) as i32;
    a.mem(&[0x41, 0x0f, 0xb6], 0x80, intrinsic);
    a.bytes(&[0x3c, bytecode::INTRINSIC_MATH_RANDOM]);
    a.jcc(0x85, miss);
    let callee = -16;
    a.mem(&[0x49, 0x8b], 0x95, callee + 8); // rdx=callee RcBox
    a.mem(&[0x48, 0x83], 0xba, strong);
    a.bytes(&[1]);
    a.jcc(0x86, miss);
    if method {
        a.cmp_byte_r13(callee - 16, 8);
        a.jcc(0x85, miss);
        a.mem(&[0x49, 0x8b], 0x8d, callee - 8); // rcx=receiver RcBox
        a.bytes(&[0x48, 0x39, 0xd1]);
        a.jcc(0x84, miss);
        a.mem(&[0x48, 0x83], 0xb9, strong);
        a.bytes(&[1]);
        a.jcc(0x86, miss);
    }
    super::numeric_call::poll(a, depth, tick, miss);
    a.mem(&[0x41, 0x89], 0x83, tick);
    if method {
        a.mem(&[0x48, 0xff], 0x89, strong);
    }
    a.mem(&[0x48, 0xff], 0x8a, strong);
    a.bytes(&[0x48, 0xb8]);
    a.bytes(&(super::next_random as *const () as u64).to_le_bytes());
    a.bytes(&[0xff, 0xd0]); // call rax, one state transition
    if method {
        a.add_sp(-16);
    }
    a.bytes(&[0x49, 0xc7, 0x45, 0xf0, 4, 0, 0, 0]); // Number
    a.bytes(&[0xf2, 0x41, 0x0f, 0x11, 0x45, 0xf8]);
    a.jmp(done);
    a.bind(miss);
}

/// Fold a positive power-of-two divisor into a mask for nonnegative
/// i32 dividends. A sign-bit check rejects negative zero as well. The
/// round trip excludes fractions, nonfinite values and out-of-range inputs.
pub(super) fn constant_remainder(a: &mut Asm, divisor: f64, done: usize) {
    let d = divisor as u32;
    if d as f64 != divisor || !d.is_power_of_two() {
        return;
    }
    let miss = a.label();
    a.cmp_byte_r13(-16, 4);
    a.jcc(0x85, miss);
    a.bytes(&[0x41, 0x80, 0x7d, 0xff, 0]); // cmp byte [r13-1],0
    a.jcc(0x88, miss); // js
    a.bytes(&[0xf2, 0x41, 0x0f, 0x10, 0x45, 0xf8]); // movsd xmm0,[r13-8]
    a.bytes(&[0xf2, 0x0f, 0x2c, 0xc0]); // cvttsd2si eax,xmm0
    a.bytes(&[0xf2, 0x0f, 0x2a, 0xc8]); // cvtsi2sd xmm1,eax
    a.bytes(&[0x66, 0x0f, 0x2e, 0xc1]);
    a.jcc(0x8a, miss);
    a.jcc(0x85, miss);
    a.bytes(&[0x25]);
    a.bytes(&(d - 1).to_le_bytes());
    a.bytes(&[0xf2, 0x0f, 0x2a, 0xc0]); // cvtsi2sd xmm0,eax
    a.bytes(&[0xf2, 0x41, 0x0f, 0x11, 0x45, 0xf8]);
    a.jmp(done);
    a.bind(miss);
}

/// Two one-byte UTF-8 strings are also single ASCII code units. Both
/// operands must have surviving owners. Equal pointers and final releases
/// stay with the helper so the two decrements are independent.
pub(super) fn compare_bytes(a: &mut Asm, setcc: u8, resume: usize) {
    use crate::lstr::{DATA_OFF, LEN_OFF};
    let miss = a.label();
    a.cmp_byte_r13(-32, 6);
    a.jcc(0x85, miss);
    a.cmp_byte_r13(-16, 6);
    a.jcc(0x85, miss);
    a.bytes(&[0x49, 0x8b, 0x4d, 0xe8]); // rcx = left
    a.bytes(&[0x49, 0x8b, 0x55, 0xf8]); // rdx = right
    a.bytes(&[0x48, 0x39, 0xd1]);
    a.jcc(0x84, miss);
    for base in [0xb9, 0xba] {
        a.mem(&[0x83], base, LEN_OFF as i32);
        a.bytes(&[1]);
        a.jcc(0x85, miss);
        a.mem(&[0x48, 0x83], base, 0);
        a.bytes(&[1]);
        a.jcc(0x86, miss);
    }
    a.bytes(&[0x48, 0xff, 0x09, 0x48, 0xff, 0x0a]); // dec [rcx], dec [rdx]
    a.mem(&[0x8a], 0x81, DATA_OFF as i32);
    a.mem(&[0x3a], 0x82, DATA_OFF as i32); // cmp al,[rdx+data]
    a.bytes(&[0x0f, setcc, 0xc0]);
    a.commit_comparison();
    a.jmp(resume);
    a.bind(miss);
}

/// Replace a plain writable field. The stack transfers its owner to the
/// packed entry only after all descriptor, value and lifetime guards pass.
pub(super) fn store(
    a: &mut Asm,
    layout: &JitLayout,
    recv: PropRecv,
    cache: usize,
    probes: Option<super::ProbeAddresses>,
    slow: usize,
) -> bool {
    let Some(probes) = probes else { return false };
    if cache == 0
        || layout.entry_accessor != layout.entry_writable
        || layout.entry_accessor != layout.entry_value + 8
    {
        return false;
    }
    let kind = match recv {
        PropRecv::StackStore => 1,
        PropRecv::StackAppend => 2,
        _ => 0,
    };
    emit_prop_receiver(a, recv, slow);
    a.bytes(&[0x49, 0xb8]); // r8 = live property cache
    a.bytes(&(cache as u64).to_le_bytes());
    a.bytes(&[0x48, 0xb8]);
    a.bytes(&(probes[super::STORE_PROBES + kind] as u64).to_le_bytes());
    a.bytes(&[0xff, 0xd0]); // call rax
    a.jcc(0x82, slow);
    true
}

// Shared leaf ABI: r10 holds the receiver and r8 points to the live IC.
// A miss returns carry with every owner and operand still in place.
pub(super) fn emit_store(a: &mut Asm, layout: &JitLayout, kind: usize) {
    use bytecode::{IC_OFF_DEPTH, IC_OFF_RECV_SHAPE, IC_OFF_SLOT, PROP_IC_WAYS};
    let [body, exotic, plain, shape, _, entries, len, size, flags, value, strong] =
        prop_probe_offsets(layout).expect("validated store layout");
    let slow = a.label();
    let append = kind == 2;
    let stack = kind != 0;
    if append {
        // Only Number + Number is side-effect free. Keep the original
        // operands for string concatenation, coercions and failed stores.
        a.cmp_byte_r13(-32, 4);
        a.jcc(0x85, slow);
        a.cmp_byte_r13(-16, 4);
        a.jcc(0x85, slow);
    }
    if stack {
        // The receiver will be released after the field is replaced.
        a.bytes(&[0x49, 0x83, 0xba]);
        a.bytes(&strong.to_le_bytes());
        a.bytes(&[1]);
        a.jcc(0x86, slow);
    }
    a.mem(&[0x4d, 0x8d], 0x9a, body);
    a.ordinary(3, plain, exotic, layout.exotic_none_tag, slow);
    a.mem(&[0x41, 0x8b], 0x83, shape);
    a.bytes(&[0xb9]);
    a.bytes(&(PROP_IC_WAYS as u32).to_le_bytes());
    let probe = a.label();
    let next = a.label();
    let hit = a.label();
    a.bind(probe);
    a.mem(&[0x41, 0x39], 0x80, IC_OFF_RECV_SHAPE as i32);
    a.jcc(0x85, next);
    // A matching creation entry needs the checked append in jit_set_prop.
    // No other way can describe an own slot for that same pre-store shape.
    a.mem(&[0x41, 0x80], 0xb8, IC_OFF_DEPTH as i32);
    a.bytes(&[0]);
    a.jcc(0x84, hit);
    a.jmp(slow);
    a.bind(next);
    a.bytes(&[0x49, 0x81, 0xc0]);
    a.bytes(&(std::mem::size_of::<bytecode::IcState>() as i32).to_le_bytes());
    a.bytes(&[0xff, 0xc9]);
    a.jcc(0x85, probe);
    // A polymorphic site may still have a common own slot. On a full
    // miss ecx is zero. Reuse the first slot only after checking its key.
    let keyed = super::short_key_offsets(layout);
    if keyed.is_some() {
        a.bytes(&[0x49, 0x81, 0xe8]); // rewind r8 to way zero
        a.bytes(&((std::mem::size_of::<bytecode::IcState>() * PROP_IC_WAYS) as i32).to_le_bytes());
        a.mem(&[0x41, 0x80], 0xb8, IC_OFF_DEPTH as i32);
        a.bytes(&[0]);
        a.jcc(0x85, slow);
    } else {
        a.jmp(slow);
    }
    a.bind(hit);
    a.bytes(&[0x45, 0x8b, 0x88]); // r9d=slot
    a.bytes(&IC_OFF_SLOT.to_le_bytes());
    a.bytes(&[0x4d, 0x39, 0x8b]);
    a.bytes(&len.to_le_bytes());
    a.jcc(0x86, slow);
    a.entries(layout, entries, 3, 0);
    a.bytes(&[0x4d, 0x69, 0xc9]);
    a.bytes(&size.to_le_bytes());
    a.bytes(&[0x4c, 0x01, 0xc8]); // rax=entry
    if let Some(offsets) = keyed {
        let validated = a.label();
        a.bytes(&[0x85, 0xc9]); // shape hits retain a nonzero way count
        a.jcc(0x85, validated);
        a.bytes(&[0x4c, 0x89, 0xd1]); // save receiver across key comparison
        super::check_short_key(a, offsets, slow);
        a.bytes(&[0x49, 0x89, 0xca]);
        a.bind(validated);
    }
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
    if append {
        // The RHS can change the property. Add the saved LHS, then
        // replace the live entry checked above, never re-read the LHS.
        a.bytes(&[0xf2, 0x41, 0x0f, 0x10, 0x45, 0xe8]); // xmm0 = lhs
        a.bytes(&[0xf2, 0x41, 0x0f, 0x58, 0x45, 0xf8]); // += rhs
        a.bytes(&[0x66, 0x0f, 0x2e, 0xc0]);
        a.jcc(0x8a, slow); // canonicalize NaNs in the helper
        a.bytes(&[0x66, 0x49, 0x0f, 0x7e, 0xc0]); // r8 = result
    } else {
        pack_top(a, slow);
    }
    replace(a, value, strong, stack, false, slow);
    if stack {
        a.bytes(&[0x49, 0xff, 0x8a]); // dec [r10 + strong]
        a.bytes(&strong.to_le_bytes());
        a.add_sp(if append { -48 } else { -32 });
    } else {
        a.add_sp(-16);
    }
    a.bytes(&[0xf8, 0xc3]); // clc; ret
    a.bind(slow);
    a.bytes(&[0xf9, 0xc3]); // stc; ret
}

fn pack_top(a: &mut Asm, slow: usize) {
    use crate::value::{PACK_BOOL, PACK_NULL, PACK_OBJ, PACK_STR, PACK_SYM, PACK_UNDEFINED};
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
        (6, PACK_STR),
        (7, PACK_SYM),
        (2, PACK_NULL),
        (0, PACK_UNDEFINED),
        (3, PACK_BOOL),
    ] {
        let next = a.label();
        a.cmp_byte_r13(-16, tag);
        a.jcc(0x85, next);
        if matches!(tag, 6..=8) {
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
}

// rax addresses a checked, writable own entry. The shape alone
// does not prove the descriptor is still writable.
fn destination(
    a: &mut Asm,
    layout: &JitLayout,
    recv: PropRecv,
    st: bytecode::IcState,
    miss: usize,
) -> bool {
    if st.depth != 0 || !super::emit_prop_word(a, layout, st, Some(recv), miss) {
        return false;
    }
    let offset = (layout.entry_size * st.slot as usize) as i32;
    a.mem(&[0xf6], 0x80, offset + layout.entry_writable as i32);
    a.bytes(&[crate::value::PROP_WRITABLE as u8]);
    a.jcc(0x84, miss);
    if offset != 0 {
        a.mem(&[0x48, 0x8d], 0x80, offset);
    }
    true
}

// For a borrowed field, r9 is the incoming owner to retain (or
// zero for a scalar). No final releases or helper calls are allowed.
fn replace(a: &mut Asm, value: i32, strong: i32, stack: bool, borrowed: bool, slow: usize) {
    use crate::value::{PACK_BIGINT, PACK_OBJ, PACK_SYM};
    let store = a.label();
    a.bytes(&[0x48, 0x8b, 0x90]);
    a.bytes(&value.to_le_bytes());
    a.bytes(&[0x48, 0x89, 0xd1, 0x48, 0xc1, 0xe9, 48]); // old tag
    a.bytes(&[0x81, 0xf9]);
    a.bytes(&((PACK_BIGINT >> 48) as u32).to_le_bytes());
    a.jcc(0x82, store); // positive doubles and non-owning scalars
    a.jcc(0x84, slow); // BigInt
    let release = a.label();
    a.bytes(&[0x81, 0xf9]);
    a.bytes(&((PACK_SYM >> 48) as u32).to_le_bytes());
    a.jcc(0x86, release); // string or symbol
    a.bytes(&[0x81, 0xf9]);
    a.bytes(&((PACK_OBJ >> 48) as u32).to_le_bytes());
    a.jcc(0x85, store); // negative double

    // LStr and the Rc boxes for symbols and objects all start with
    // the strong count. Final drops still need the type-specific helper.
    a.bind(release);
    a.bytes(&[0x48, 0xc1, 0xe2, 16, 0x48, 0xc1, 0xea, 16]);
    if stack {
        // The old value could own the receiver too. Leave self-references
        // to the checked helper rather than consuming its last owner.
        a.bytes(&[0x4c, 0x39, 0xd2]);
        a.jcc(0x84, slow);
    }
    a.bytes(&[0x48, 0x83, 0xba]);
    a.bytes(&strong.to_le_bytes());
    a.bytes(&[1]);
    a.jcc(0x86, slow);
    a.bytes(&[0x48, 0xff, 0x8a]);
    a.bytes(&strong.to_le_bytes());
    a.bind(store);
    if borrowed {
        let scalar = a.label();
        a.bytes(&[0x4d, 0x85, 0xc9]);
        a.jcc(0x84, scalar);
        a.mem(&[0x49, 0xff], 0x81, strong);
        a.bind(scalar);
    }
    a.bytes(&[0x4c, 0x89, 0x80]);
    a.bytes(&value.to_le_bytes());
}

// A property move with two independently guarded receivers. The
// original source owner remains rooted while we validate both ends.
pub(super) fn copy_field(
    a: &mut Asm,
    layout: &JitLayout,
    recv: PropRecv,
    st: bytecode::IcState,
    miss: usize,
) {
    use crate::value::{PACK_BIGINT, PACK_OBJ, PACK_SYM};
    let scalar = a.label();
    a.bytes(&[0x49, 0x89, 0xd0, 0x45, 0x31, 0xc9, 0x48, 0xc1, 0xea, 48]);
    a.bytes(&[0x81, 0xfa]);
    a.bytes(&((PACK_BIGINT >> 48) as u32).to_le_bytes());
    a.jcc(0x82, scalar);
    a.jcc(0x84, miss); // BigInt
    let owned = a.label();
    a.bytes(&[0x81, 0xfa]);
    a.bytes(&((PACK_SYM >> 48) as u32).to_le_bytes());
    a.jcc(0x86, owned); // string or symbol
    a.bytes(&[0x81, 0xfa]);
    a.bytes(&((PACK_OBJ >> 48) as u32).to_le_bytes());
    a.jcc(0x85, scalar);
    a.bind(owned);
    a.bytes(&[0x4d, 0x89, 0xc1, 0x49, 0xc1, 0xe1, 16, 0x49, 0xc1, 0xe9, 16]);
    a.bind(scalar);
    if !destination(a, layout, recv, st, miss) {
        a.jmp(miss);
        return;
    }
    replace(
        a,
        layout.entry_value as i32,
        layout.rc_strong_off as i32,
        false,
        true,
        miss,
    );
}

// The call probe has already checked the live function identity. Keep the
// existing Pop in place. The discard helpers leave Undefined in the result.
pub(super) fn builtin(a: &mut Asm, argc: u16, discard: bool, done: usize, unwind: usize) {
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
        // Replace the cache way with the intrinsic id and argument count.
        a.bytes(&[0x45, 0x0f, 0xb7, 0xd2]); // movzx r10d,r10w
        a.bytes(&[0x41, 0x81, 0xca]); // or r10d, packed
        a.bytes(&(((id as u32) << 16) | ((argc as u32) << 24)).to_le_bytes());
        a.helper_spflag_r10(crate::jit::H_INTRINSIC, unwind);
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
        1 => {
            emit(INTRINSIC_ARRAY_PUSH, &[(-48, 8)]);
            emit(INTRINSIC_STRING_CONCAT, &[(-48, 6)]);
        }
        2 => emit(INTRINSIC_STRING_SUBSTRING, &[(-64, 6), (-32, 4), (-16, 4)]),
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
    if cache == 0 {
        return false;
    }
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

/// Only a positive ASCII hint proves byte length equals UTF-16 length.
/// Local and this receivers are borrowed. A stack receiver is consumed,
/// so leave the last reference to the ordinary drop path.
pub(super) fn string_length(a: &mut Asm, recv: Option<PropRecv>, done: usize) {
    use crate::lstr;
    let miss = a.label();
    match recv {
        Some(PropRecv::Slot(slot)) => {
            let off = i32::from(slot) * 16;
            a.load_byte_r15(off);
            a.bytes(&[0x83, 0xf8, 6]);
            a.jcc(0x85, miss);
            a.mem(&[0x4d, 0x8b], 0x8f, off + 8);
        }
        Some(PropRecv::This) => {
            a.bytes(&[0x49, 0x8b, 0x44, 0x24, 0x30, 0x80, 0x38, 6]);
            a.jcc(0x85, miss);
            a.bytes(&[0x4c, 0x8b, 0x48, 8]);
        }
        None => {
            a.cmp_byte_r13(-16, 6);
            a.jcc(0x85, miss);
            a.bytes(&[0x4d, 0x8b, 0x4d, 0xf8, 0x49, 0x83, 0x39, 1]);
            a.jcc(0x86, miss);
        }
        _ => unreachable!(),
    }
    a.mem(&[0x41, 0xf7], 0x81, lstr::CAP_OFF as i32);
    a.bytes(&lstr::ASCII_HINT.to_le_bytes());
    a.jcc(0x84, miss);
    a.mem(&[0x41, 0x8b], 0x81, lstr::LEN_OFF as i32);
    a.bytes(&[0xf2, 0x48, 0x0f, 0x2a, 0xc0]); // xmm0 = double(zero-extended len)
    a.bytes(&[0x66, 0x48, 0x0f, 0x7e, 0xc2]); // rdx = result bits
    a.bytes(&[0xb8, 4, 0, 0, 0]);
    if recv.is_none() {
        a.bytes(&[0x49, 0xff, 0x09]);
        a.store_pair_r13(-16);
    } else {
        a.store_pair_r13(0);
        a.add_sp(16);
    }
    a.jmp(done);
    a.bind(miss);
}

/// Array shapes exclude index keys, so use the object's own length-slot
/// memo. A missing memo takes the ordinary path, which may repopulate it.
pub(super) fn array_length(a: &mut Asm, layout: &JitLayout, recv: Option<PropRecv>, done: usize) {
    let Some([.., strong]) = prop_probe_offsets(layout) else {
        return;
    };
    let miss = a.label();
    if let Some(recv) = recv {
        emit_prop_receiver(a, recv, miss);
    } else {
        // A chained read such as obj.text.length owns its receiver on the
        // stack. ASCII byte length is the UTF-16 length. Let the helper
        // handle the final owner, which can require deallocation.
        use crate::lstr;
        let object = a.label();
        a.cmp_byte_r13(-16, 6);
        a.jcc(0x85, object);
        a.bytes(&[0x4d, 0x8b, 0x55, 0xf8]); // r10 = LStr
        a.mem(&[0x41, 0xf7], 0x82, lstr::CAP_OFF as i32);
        a.bytes(&lstr::ASCII_HINT.to_le_bytes());
        a.jcc(0x84, miss);
        a.bytes(&[0x49, 0x83, 0x3a, 1]); // strong > 1
        a.jcc(0x86, miss);
        a.mem(&[0x41, 0x8b], 0x82, lstr::LEN_OFF as i32);
        a.bytes(&[0xf2, 0x48, 0x0f, 0x2a, 0xc0]); // cvtsi2sd xmm0, rax
        a.bytes(&[0x49, 0xff, 0x0a]); // release the stack owner
        a.bytes(&[0x49, 0xc7, 0x45, 0xf0, 4, 0, 0, 0]);
        a.bytes(&[0xf2, 0x41, 0x0f, 0x11, 0x45, 0xf8]);
        a.jmp(done);
        a.bind(object);
        a.cmp_byte_r13(-16, 8);
        a.jcc(0x85, miss);
        a.bytes(&[0x4d, 0x8b, 0x55, 0xf8, 0x49, 0x83, 0xba]);
        a.bytes(&strong.to_le_bytes());
        a.bytes(&[1]);
        a.jcc(0x86, miss);
    }
    length_word(a, layout, miss);
    a.bytes(&[0xb8, 4, 0, 0, 0]);
    if recv.is_none() {
        a.bytes(&[0x49, 0xff, 0x8a]);
        a.bytes(&strong.to_le_bytes());
        a.add_sp(-16);
    }
    a.store_pair_r13(0);
    a.add_sp(16);
    a.jmp(done);
    a.bind(miss);
}

/// r10 is a borrowed object, rdx receives the packed numeric length.
pub(super) fn length_word(a: &mut Asm, layout: &JitLayout, miss: usize) {
    let [body, exotic, plain, _, _, entries, len, size, flags, value, _] =
        prop_probe_offsets(layout).unwrap();
    a.bytes(&[0x4d, 0x8d, 0x9a]); // r11 = object
    a.bytes(&body.to_le_bytes());
    a.bytes(&[0x41, 0x80, 0xbb]);
    a.bytes(&exotic.to_le_bytes());
    a.bytes(&[layout.exotic_array_tag]);
    let typed = a.label();
    let done = a.label();
    a.jcc(0x85, typed);
    a.bytes(&[0x41, 0x80, 0xbb]);
    a.bytes(&plain.to_le_bytes());
    a.bytes(&[0]);
    a.jcc(0x84, miss);
    a.bytes(&[0x41, 0x8b, 0x83]);
    a.bytes(&((layout.obj_props + layout.props_len_slot) as i32).to_le_bytes());
    a.bytes(&[0x49, 0x39, 0x83]); // slot < entries.len
    a.bytes(&len.to_le_bytes());
    a.jcc(0x86, miss);
    a.bytes(&[0x48, 0x69, 0xc0]);
    a.bytes(&size.to_le_bytes());
    a.add_entries(layout, entries);
    a.bytes(&[0xf6, 0x80]);
    a.bytes(&flags.to_le_bytes());
    a.bytes(&[crate::value::PROP_ACCESSOR as u8]);
    a.jcc(0x85, miss);
    a.bytes(&[0x48, 0x8b, 0x90]); // rdx = array length, always a number
    a.bytes(&value.to_le_bytes());
    a.jmp(done);
    a.bind(typed);
    super::typed::length(a, layout, miss);
    a.bind(done);
}

/// In-bounds Latin-1 indexing and single-unit construction. The
/// identity probe has selected a live CallIc. Keep r8 and r10 intact for
/// the normal call if the receiver, index, ownership or poll checks fail.
pub(super) fn code_unit(a: &mut Asm, stub: usize, done: usize) {
    let other = a.label();
    let probe = a.label();
    a.mem(
        &[0x41, 0x0f, 0xb6],
        0x80,
        std::mem::offset_of!(bytecode::CallIc, intrinsic) as i32,
    );
    a.bytes(&[0x3c, bytecode::INTRINSIC_ASCII_CODE_UNIT]);
    a.jcc(0x84, probe);
    a.bytes(&[0x3c, bytecode::INTRINSIC_FROM_CHAR_CODE]);
    a.jcc(0x84, probe);
    a.bytes(&[0x3c, bytecode::INTRINSIC_CHAR_AT]);
    a.jcc(0x85, other);
    a.bind(probe);
    a.bytes(&[0xe8]);
    a.rel32(stub);
    a.bytes(&[0x48, 0x85, 0xc0]);
    a.jcc(0x85, done);
    a.bind(other);
}

pub(super) fn code_unit_stub(
    a: &mut Asm,
    stub: usize,
    strong: i32,
    interp: &crate::interpreter::InterpLayout,
) {
    use crate::lstr;
    let miss = a.label();
    a.bind(stub);
    let from = a.label();
    let latin1 = a.label();
    let loaded = a.label();
    let cached = a.label();
    // The call probe leaves the verified intrinsic id in al.
    a.bytes(&[0x3c, bytecode::INTRINSIC_FROM_CHAR_CODE]);
    a.jcc(0x84, from);
    a.cmp_byte_r13(-48, 6);
    a.jcc(0x85, miss);
    a.cmp_byte_r13(-16, 4);
    a.jcc(0x85, miss);
    a.bytes(&[0x4d, 0x8b, 0x4d, 0xd8]); // r9 = string
                                        // Unsigned bounds reject negatives, NaN and conversion overflow.
    a.bytes(&[0xf2, 0x49, 0x0f, 0x2c, 0x4d, 0xf8]); // rcx = truncated index
    a.mem(&[0x41, 0xf7], 0x81, lstr::CAP_OFF as i32);
    a.bytes(&lstr::ASCII_HINT.to_le_bytes());
    a.jcc(0x84, cached);
    a.mem(&[0x41, 0x8b], 0x81, lstr::LEN_OFF as i32);
    a.bytes(&[0x48, 0x39, 0xc1]);
    a.jcc(0x83, miss);
    a.bytes(&[0x41, 0x0f, 0xb6, 0x8c, 0x09]); // ecx = byte [r9 + rcx + data]
    a.bytes(&(lstr::DATA_OFF as i32).to_le_bytes());
    a.jmp(loaded);
    a.bind(cached);
    // All three methods agree on Latin-1. Larger units may need a
    // surrogate pair for codePointAt or an allocation for charAt.
    cached_unit(a, interp, 255, miss);
    a.bind(loaded);
    a.bytes(&[0x49, 0x8b, 0x55, 0xe8]); // rdx = callee
    a.mem(&[0x49, 0x83], 0xb9, 0); // LStr strong count
    a.bytes(&[1]);
    a.jcc(0x86, miss);
    a.mem(&[0x48, 0x83], 0xba, strong);
    a.bytes(&[1]);
    a.jcc(0x86, miss);
    super::numeric_call::poll(a, interp.depth as i32, interp.gc_tick as i32, miss);
    a.mem(&[0x41, 0x89], 0x83, interp.gc_tick as i32);
    a.bytes(&[0x49, 0xff, 0x09]);
    a.mem(&[0x48, 0xff], 0x8a, strong);
    a.add_sp(-32);
    let numeric = a.label();
    a.mem(
        &[0x41, 0x80],
        0xb8,
        std::mem::offset_of!(bytecode::CallIc, intrinsic) as i32,
    );
    a.bytes(&[bytecode::INTRINSIC_CHAR_AT]);
    a.jcc(0x85, numeric);
    a.jmp(latin1);

    // String.fromCharCode with a numeric argument and object receiver.
    // Reject aliased owners and last references before committing either drop.
    a.bind(from);
    a.cmp_byte_r13(-48, 8);
    a.jcc(0x85, miss);
    a.cmp_byte_r13(-16, 4);
    a.jcc(0x85, miss);
    a.bytes(&[0xf2, 0x49, 0x0f, 0x2c, 0x4d, 0xf8]);
    a.bytes(&[0x48, 0x81, 0xf9, 0xff, 0, 0, 0]);
    a.jcc(0x87, miss);
    a.bytes(&[0x4d, 0x8b, 0x4d, 0xd8, 0x49, 0x8b, 0x55, 0xe8]);
    a.bytes(&[0x49, 0x39, 0xd1]); // cmp r9,rdx
    a.jcc(0x84, miss);
    a.mem(&[0x49, 0x83], 0xb9, strong);
    a.bytes(&[1]);
    a.jcc(0x86, miss);
    a.mem(&[0x48, 0x83], 0xba, strong);
    a.bytes(&[1]);
    a.jcc(0x86, miss);
    super::numeric_call::poll(a, interp.depth as i32, interp.gc_tick as i32, miss);
    a.mem(&[0x41, 0x89], 0x83, interp.gc_tick as i32);
    a.mem(&[0x49, 0xff], 0x89, strong);
    a.mem(&[0x48, 0xff], 0x8a, strong);
    a.add_sp(-32);
    a.bytes(&[0x49, 0xc7, 0x45, 0xf0, 6, 0, 0, 0]); // String

    // Both paths have proved ecx is in the pinned table's range.
    a.bind(latin1);
    a.mem(&[0x49, 0x8b], 0x83, interp.latin1_units as i32); // rax = [r11+table]
    a.bytes(&[0x48, 0x8b, 0x04, 0xc8]); // rax = [rax+rcx*8]
    a.bytes(&[0x48, 0xff, 0x00]); // inc LStr strong count
    a.bytes(&[0x49, 0x89, 0x45, 0xf8, 0xc3]); // [r13-8] = rax; non-null success
    a.bind(numeric);
    a.bytes(&[0xf2, 0x0f, 0x2a, 0xc1]); // xmm0 = code unit as double
    a.bytes(&[0x49, 0xc7, 0x45, 0xf0, 4, 0, 0, 0]);
    a.bytes(&[0xf2, 0x41, 0x0f, 0x11, 0x45, 0xf8]);
    a.bytes(&[0xb8, 1, 0, 0, 0, 0xc3]);
    a.bind(miss);
    a.bytes(&[0x31, 0xc0, 0xc3]);
}

/// An owned accumulator can absorb one ASCII byte without calling Rust.
/// Only non-final RHS decrements are allowed. The counts prove the two
/// buffers cannot alias. One byte of valid UTF-8 preserves the ASCII hint
/// and cannot form a surrogate pair with the existing suffix.
pub(super) fn append_byte(a: &mut Asm, resume: usize) {
    use crate::lstr::{ASCII_HINT, CAP_OFF, DATA_OFF, LEN_OFF};
    let miss = a.label();
    a.cmp_byte_r13(-32, 6);
    a.jcc(0x85, miss);
    a.cmp_byte_r13(-16, 6);
    a.jcc(0x85, miss);
    a.bytes(&[0x49, 0x8b, 0x4d, 0xe8]); // rcx = left
    a.bytes(&[0x49, 0x8b, 0x55, 0xf8]); // rdx = right
    a.bytes(&[0x48, 0x83, 0x39, 1]);
    a.jcc(0x85, miss);
    a.bytes(&[0x48, 0x83, 0x3a, 1]);
    a.jcc(0x86, miss);
    a.mem(&[0x83], 0xba, LEN_OFF as i32);
    a.bytes(&[1]);
    a.jcc(0x85, miss);
    a.mem(&[0x8b], 0x81, LEN_OFF as i32); // eax = len
    a.bytes(&[0x3d]);
    a.bytes(&(crate::interpreter::MAX_STR_LEN as u32).to_le_bytes());
    a.jcc(0x83, miss);
    a.mem(&[0x44, 0x8b], 0x81, CAP_OFF as i32);
    a.bytes(&[0x41, 0x81, 0xe0]);
    a.bytes(&(!ASCII_HINT).to_le_bytes());
    a.bytes(&[0x44, 0x39, 0xc0]); // cmp eax,r8d
    a.jcc(0x83, miss);
    a.bytes(&[0x48, 0xff, 0x0a]); // dec [rdx]
    a.mem(&[0x8a], 0x92, DATA_OFF as i32); // dl = right byte
    a.bytes(&[0x88, 0x94, 0x01]); // [rcx+rax+data] = dl
    a.bytes(&(DATA_OFF as i32).to_le_bytes());
    a.mem(&[0xff], 0x81, LEN_OFF as i32);
    a.add_sp(-16);
    a.jmp(resume);
    a.bind(miss);
}

#[cfg(test)]
mod unary_tests {
    use crate::{bytecode::Tier, Completion, Engine};

    #[test]
    fn unary_math_cache_checks_callable_and_numeric_argument() {
        let source = r#"
            var mul=Math.imul, obj={op:mul}, order="";
            function product(x,y) {return mul(x,y);}
            function via(x,y) {return obj.op(x,y);}
            for(var j=0;j<2000;j++){
                check(product(4294967295,j)===-j);
                check(via(-3.99,j+0.25)===-3*j);
            }
            check(product(2**40+7,3)===21 && product(2**70,3)===0);
            check(via(Infinity,2)===0 && via(NaN,2)===0 && Object.is(via(-0,1),0));
            check(product({valueOf(){order+="a";return 7;}},{valueOf(){order+="b";return 6;}})===42 && order==="ab");
            obj.op=function(x,y){return this===obj ? x+y : -1;};
            check(via(3,4)===7);
            var f=Math.floor, a={op:Math.abs}, count=0;
            function call(x) {return f(x);}
            function method(x) {return a.op(x);}
            function check(ok){if(!ok)throw Error("math");}
            for(var i=0;i<3000;++i){
                check(call(-i-0.75)===-i-1);
                check(method(-i)===i);
            }
            check(Object.is(call(-0),-0) && Object.is(method(-0),0));
            check(Number.isNaN(call(NaN)) && method(-Infinity)===Infinity);
            check(call({valueOf(){count++;return -1.2;}})===-2 && count===1);
            try{method({valueOf(){throw 42;}});}catch(e){check(e===42);count++;}
            check(count===2);
            a.op=Math.sqrt;
            check(method(9)===3 && Object.is(method(-0),-0));
            a.op=function(x){return this===a ? x*7 : 0;};
            check(method(6)===42);
            f=new Proxy(Math.floor,{apply(t,r,args){return args[0]+12;}});
            check(call(1.25)===13.25);
            true
        "#;
        for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(8);
            match engine.eval(source, false).unwrap() {
                Completion::Value(v) => assert_eq!(v, "true", "{tier:?}"),
                Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
            }
        }
    }
}

// r9 is a borrowed LStr, rcx a truncated index. HotUnits retains the
// source and backing units. Neither can change during this leaf probe.
// Return the bounded UTF-16 unit in ecx, clobbering rax and r11.
pub(super) fn cached_unit(
    a: &mut Asm,
    interp: &crate::interpreter::InterpLayout,
    limit: u8,
    miss: usize,
) {
    use crate::interpreter::HotUnits;
    use std::mem::offset_of;
    a.bytes(&[0x4d, 0x8b, 0x5c, 0x24, 0x48]); // r11 = interp
    a.mem(&[0x49, 0x8b], 0x83, interp.hot_units as i32);
    a.bytes(&[0x48, 0x85, 0xc0]);
    a.jcc(0x84, miss);
    a.mem(&[0x4c, 0x3b], 0x88, offset_of!(HotUnits, source) as i32);
    a.jcc(0x85, miss);
    a.mem(&[0x48, 0x3b], 0x88, offset_of!(HotUnits, len) as i32);
    a.jcc(0x83, miss);
    a.mem(&[0x48, 0x8b], 0x80, offset_of!(HotUnits, data) as i32);
    a.bytes(&[0x0f, 0xb7, 0x0c, 0x48]); // movzx ecx,word [rax+rcx*2]
    a.bytes(&[0x81, 0xf9]);
    a.bytes(&u32::from(limit).to_le_bytes());
    a.jcc(0x87, miss);
}
