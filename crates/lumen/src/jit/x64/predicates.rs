//! Predicate operations that can consume their inputs without a runtime call.
//! The ordinary templates remain valid branch targets, even when a successful
//! predicate jumps directly to a successor of the following conditional.
use super::{numeric_call, prop_probe_offsets, Asm, Op};
use crate::{interpreter::InterpLayout, value::JitLayout};

/// Share the less common type arms across all sites in a chunk. Calls use the
/// generated frame registers directly. Comparisons return the Boolean in al
/// with carry clear, or set carry to retry at the original bytecode location.
#[derive(Default)]
pub(super) struct Stubs {
    truth: [Option<usize>; 2],
    equality: [Option<usize>; 2],
    instance: Option<usize>,
}

fn call(a: &mut Asm, entry: &mut Option<usize>) {
    let label = *entry.get_or_insert_with(|| a.label());
    a.bytes(&[0xe8]);
    a.rel32(label);
}

impl Stubs {
    pub(super) fn truthy(&mut self, a: &mut Asm, pop: bool) {
        call(a, &mut self.truth[pop as usize]);
    }

    pub(super) fn compare(&mut self, a: &mut Asm, op: Op, cache: usize, slow: usize) {
        if matches!(op, Op::InstanceOf(_)) {
            a.bytes(&[0x49, 0xb9]); // r9 = this site's cache
            a.bytes(&(cache as u64).to_le_bytes());
            call(a, &mut self.instance);
        } else {
            let strict = matches!(op, Op::StrictEq | Op::StrictNotEq);
            call(a, &mut self.equality[strict as usize]);
        }
        a.jcc(0x82, slow);
        if matches!(op, Op::NotEq | Op::StrictNotEq) {
            a.bytes(&[0x34, 1]);
        }
    }

    pub(super) fn emit(self, a: &mut Asm, layout: &JitLayout, il: &InterpLayout) {
        for (pop, entry) in self.truth.into_iter().enumerate() {
            if let Some(entry) = entry {
                a.bind(entry);
                a.truthy(pop != 0, layout);
                a.bytes(&[0xc3]);
            }
        }
        let miss = a.label();
        for (strict, entry) in self.equality.into_iter().enumerate() {
            if let Some(entry) = entry {
                a.bind(entry);
                equality(a, layout, strict != 0, miss);
                a.bytes(&[0xf8, 0xc3]); // clc; ret
            }
        }
        if let Some(entry) = self.instance {
            a.bind(entry);
            if instance(a, layout, il, miss) {
                a.bytes(&[0xf8, 0xc3]);
            }
        }
        a.bind(miss);
        a.bytes(&[0xf9, 0xc3]); // stc; ret
    }
}

// Both operands have strong counts in r8/r9. Check both decrements before either
// commit. Two aliases need a third live reference.
fn shared_pair(a: &mut Asm, strong: i32, slow: usize) {
    a.bytes(&[0x4d, 0x8b, 0x45, 0xe8, 0x4d, 0x8b, 0x4d, 0xf8]);
    a.bytes(&[0x49, 0x83, 0xb9]);
    a.bytes(&strong.to_le_bytes());
    a.bytes(&[1]);
    a.jcc(0x86, slow);
    a.bytes(&[
        0x4d, 0x39, 0xc8, 0x0f, 0x94, 0xc2, 0x0f, 0xb6, 0xd2, 0xff, 0xc2,
    ]);
    a.bytes(&[0x49, 0x39, 0x90]);
    a.bytes(&strong.to_le_bytes());
    a.jcc(0x86, slow);
}

fn drop_pair(a: &mut Asm, strong: i32) {
    for op in [0x88, 0x89] {
        a.bytes(&[0x49, 0xff, op]);
        a.bytes(&strong.to_le_bytes());
    }
}

// eax = boolean. Bypass boolean materialization and truthiness dispatch for
// a consumed condition. Only the successful arm skips the original bytecodes.
pub(super) fn finish(a: &mut Asm, ops: &[Op], pcs: &[usize], pc: usize, done: usize) {
    if let Some((dest, other, cc)) = match &ops[pc + 1..] {
        [Op::JumpIfFalse(t), _, ..] => Some((pcs[*t as usize], pcs[pc + 2], 0x84)),
        [Op::Not, Op::JumpIfFalse(t), _, ..] => Some((pcs[*t as usize], pcs[pc + 3], 0x85)),
        _ => None,
    } {
        a.add_sp(-32);
        a.bytes(&[0x84, 0xc0]);
        a.jcc(cc, dest);
        a.jmp(other);
    } else {
        a.bytes(&[0x0f, 0xb6, 0xc0, 0xc1, 0xe0, 8, 0x83, 0xc8, 3, 0x31, 0xd2]);
        a.store_pair_r13(-32);
        a.add_sp(-16);
        a.jmp(done);
    }
}

fn equality(a: &mut Asm, layout: &JitLayout, strict: bool, slow: usize) {
    let have = a.label();
    let different = a.label();
    let both_objects = a.label();
    let both_strings = a.label();
    let bools = a.label();
    let numbers = a.label();
    a.load_byte_r13(-32);
    a.bytes(&[0x41, 0x0f, 0xb6, 0x4d, 0xf0, 0x39, 0xc8]); // ecx=rhs tag
    a.jcc(0x85, different);
    a.bytes(&[0x83, 0xf8, 4]);
    a.jcc(0x84, numbers);
    a.bytes(&[0x83, 0xf8, 8]);
    a.jcc(0x84, both_objects);
    if layout.rc_strong_off == 0 {
        a.bytes(&[0x83, 0xf8, 6]);
        a.jcc(0x84, both_strings);
    }
    a.bytes(&[0x83, 0xf8, 3]);
    a.jcc(0x87, slow); // string, symbol, BigInt
    a.jcc(0x84, bools);
    a.bytes(&[0xb0, 1]);
    a.jmp(have);
    a.bind(bools);
    a.bytes(&[
        0x41, 0x8a, 0x45, 0xe1, 0x41, 0x3a, 0x45, 0xf1, 0x0f, 0x94, 0xc0,
    ]);
    a.jmp(have);
    a.bind(numbers);
    a.bytes(&[
        0xf2, 0x41, 0x0f, 0x10, 0x45, 0xe8, 0x66, 0x41, 0x0f, 0x2e, 0x45, 0xf8, 0x0f, 0x94, 0xc0,
        0x0f, 0x9b, 0xc2, 0x20, 0xd0,
    ]);
    a.jmp(have);
    a.bind(both_objects);
    let strong = layout.rc_strong_off as i32;
    shared_pair(a, strong, slow);
    a.bytes(&[0x4d, 0x39, 0xc8, 0x0f, 0x94, 0xc0]);
    drop_pair(a, strong);
    a.jmp(have);
    a.bind(both_strings);
    if strong == 0 {
        // LStr equality is byte equality. Check identity and length
        // before comparing small equal-size buffers directly.
        let commit = a.label();
        shared_pair(a, strong, slow);
        a.bytes(&[0xb0, 1, 0x4d, 0x39, 0xc8]);
        a.jcc(0x84, commit);
        let len = crate::lstr::LEN_OFF as u8;
        a.bytes(&[0x41, 0x8b, 0x48, len, 0x41, 0x3b, 0x49, len]);
        let unequal = a.label();
        let compare = a.label();
        a.jcc(0x85, unequal);
        a.bytes(&[0x85, 0xc9]); // empty strings
        a.jcc(0x84, commit);
        a.bytes(&[0x83, 0xf9, 16]);
        a.jcc(0x87, slow);
        // Count backwards from the proven common length. Never read
        // padding, even for a short string ending at a page boundary.
        let data = crate::lstr::DATA_OFF as u8;
        a.bind(compare);
        a.bytes(&[0xff, 0xc9]); // dec ecx
        a.bytes(&[0x41, 0x8a, 0x54, 0x08, data]); // dl = [r8+rcx+data]
        a.bytes(&[0x41, 0x3a, 0x54, 0x09, data]); // cmp dl,[r9+rcx+data]
        a.jcc(0x85, unequal);
        a.bytes(&[0x85, 0xc9]);
        a.jcc(0x85, compare);
        a.jmp(commit);
        a.bind(unequal);
        a.bytes(&[0x31, 0xc0]);
        a.bind(commit);
        drop_pair(a, strong);
        a.jmp(have);
    }
    a.bind(different);
    // Normalize to eax=larger tag, ecx=smaller. For loose equality the
    // smaller operand must be nullish or coercion may execute JS.
    let sorted = a.label();
    a.jcc(0x87, sorted);
    a.bytes(&[0x91]); // xchg eax,ecx
    a.bind(sorted);
    if !strict {
        a.bytes(&[0x83, 0xf9, 2]);
        a.jcc(0x87, slow);
    } else {
        a.bytes(&[0x83, 0xf9, 4]);
        a.jcc(0x87, slow);
    }
    let scalar = a.label();
    a.bytes(&[0x83, 0xf8, 4]);
    a.jcc(0x86, scalar);
    a.bytes(&[0x83, 0xf8, 5]);
    a.jcc(0x84, slow);
    a.bytes(&[
        0x49, 0x8b, 0x55, 0xf8, 0x41, 0x38, 0x45, 0xe0, 0x49, 0x0f, 0x44, 0x55, 0xe8,
    ]);
    if !strict {
        // Host installation clears ic_plain on each HTMLDDA object. Check
        // the actual operand, even when another realm has installed one.
        let ordinary = a.label();
        a.bytes(&[0x83, 0xf8, 8]);
        a.jcc(0x85, ordinary);
        a.bytes(&[0x80, 0xba]);
        a.bytes(&((layout.obj_from_rc + layout.obj_ic_plain) as i32).to_le_bytes());
        a.bytes(&[0]);
        a.jcc(0x84, slow);
        a.bind(ordinary);
    }
    a.guard_dec_strong_rdx(strong, slow);
    a.bytes(&[0x31, 0xc0]);
    a.jmp(have);
    a.bind(scalar);
    if strict {
        a.bytes(&[0x31, 0xc0]);
    } else {
        a.bytes(&[0x83, 0xf8, 2, 0x0f, 0x96, 0xc0]);
    }
    a.bind(have);
}

// Function.prototype[@@hasInstance] is non-writable and non-configurable.
// The cached shape proves no own override. Read .prototype live, since its
// value may change without a shape transition.
fn instance(a: &mut Asm, layout: &JitLayout, il: &InterpLayout, slow: usize) -> bool {
    let Some(offsets) = prop_probe_offsets(layout) else {
        return false;
    };
    if !il.valid
        || il.function_proto > i32::MAX as usize
        || layout.obj_is_constructor > i32::MAX as usize
    {
        return false;
    }
    let [body, _, _, _, proto, _, _, _, _, value, strong] = offsets;
    a.cmp_byte_r13(-16, 8);
    a.jcc(0x85, slow);
    a.bytes(&[0x49, 0x8b, 0x44, 0x24, 32, 0x80, 0x38, 0]);
    a.jcc(0x84, slow);
    a.mem(&[0x4d, 0x8b], 0x9d, -8);
    numeric_call::own_entry_tag_r9::<1>(a, layout, offsets, layout.exotic_none_tag, slow);
    a.bytes(&[0x41, 0x80, 0xbb]);
    a.bytes(&(layout.obj_is_constructor as i32).to_le_bytes());
    a.bytes(&[0]);
    a.jcc(0x84, slow);
    a.bytes(&[0x49, 0x8b, 0x54, 0x24, 72, 0x48, 0x8b, 0x92]);
    a.bytes(&(il.function_proto as i32).to_le_bytes());
    a.bytes(&[0x49, 0x39, 0x93]);
    a.bytes(&proto.to_le_bytes());
    a.jcc(0x85, slow);
    a.bytes(&[0x48, 0x8b, 0x88]);
    a.bytes(&value.to_le_bytes());
    a.bytes(&[
        0x48, 0x89, 0xca, 0x48, 0xc1, 0xea, 48, 0x81, 0xfa, 0xf9, 0xff, 0, 0,
    ]);
    a.jcc(0x85, slow);
    // Only after proving the ordinary RHS path may we reject primitives.
    // String and symbol payloads use the same strong-count offset as objects.
    let object = a.label();
    let scalar = a.label();
    let done = a.label();
    a.cmp_byte_r13(-32, 8);
    a.jcc(0x84, object);
    a.cmp_byte_r13(-32, 5);
    a.jcc(0x84, slow); // BigInt
    a.jcc(0x82, scalar);
    shared_pair(a, strong, slow);
    drop_pair(a, strong);
    a.bytes(&[0x31, 0xc0]);
    a.jmp(done);
    a.bind(scalar);
    a.bytes(&[0x49, 0x8b, 0x55, 0xf8]); // rdx = RHS
    a.guard_dec_strong_rdx(strong, slow);
    a.bytes(&[0x31, 0xc0]);
    a.jmp(done);
    a.bind(object);
    a.bytes(&[0x48, 0xc1, 0xe1, 16, 0x48, 0xc1, 0xe9, 16]);
    shared_pair(a, strong, slow);
    let walk = a.label();
    let end = a.label();
    a.bytes(&[0x4c, 0x89, 0xc2, 0x31, 0xc0]);
    a.bind(walk);
    a.bytes(&[0x48, 0x8b, 0x92]);
    a.bytes(&(body + proto).to_le_bytes());
    a.bytes(&[0x48, 0x85, 0xd2]);
    a.jcc(0x84, end);
    a.bytes(&[0x48, 0x39, 0xca]);
    a.jcc(0x85, walk);
    a.bytes(&[0xb0, 1]);
    a.bind(end);
    drop_pair(a, strong);
    a.bind(done);
    true
}

/// Borrow the operands for a consumed comparison, so even a reference in a
/// hot null check never needs a clone/drop pair. Every guard miss goes back
/// to the original load with the operand stack still untouched.
pub(super) fn local_branch(
    a: &mut Asm,
    source: &super::Source<'_>,
    layout: &JitLayout,
    pcs: &[usize],
    pc: usize,
    lhs: i32,
    slow: usize,
) {
    // A consumed local condition can borrow the value without ever
    // materializing an operand stack owner. Keep the ordinary load for
    // BigInt, TDZ and potential HTMLDDA, and all other branch entries.
    let branch = match &source.jit_ops()[pc + 1..] {
        [Op::JumpIfFalse(t), _, ..] => Some((pcs[pc + 2], pcs[*t as usize])),
        [Op::Not, Op::JumpIfFalse(t), _, ..] => Some((pcs[*t as usize], pcs[pc + 3])),
        _ => None,
    };
    if let Some((yes, no)) = branch {
        let Some([body, _, plain, ..]) = prop_probe_offsets(layout) else {
            return;
        };
        let boolean = a.label();
        let number = a.label();
        let string = a.label();
        a.load_byte_r15(lhs);
        a.bytes(&[0x3c, 3]);
        a.jcc(0x84, boolean);
        a.bytes(&[0x3c, 4]);
        a.jcc(0x84, number);
        a.bytes(&[0x3c, 1]);
        a.jcc(0x84, slow); // TDZ
        a.bytes(&[0x3c, 2]);
        a.jcc(0x86, no);
        a.bytes(&[0x3c, 7]);
        a.jcc(0x84, yes); // Symbol
        a.mem(&[0x49, 0x8b], 0x97, lhs + 8);
        a.bytes(&[0x3c, 6]);
        a.jcc(0x84, string);
        a.bytes(&[0x3c, 8]);
        a.jcc(0x85, slow);
        a.mem(&[0x80], 0xba, body + plain);
        a.bytes(&[0]);
        a.jcc(0x84, slow);
        a.jmp(yes);
        a.bind(number);
        a.bytes(&[0x66, 0x0f, 0xef, 0xc0]); // xmm0=0
        a.mem(&[0x66, 0x41, 0x0f, 0x2e], 0x87, lhs + 8);
        a.jcc(0x84, no); // ZF for both zeroes and NaN
        a.jmp(yes);
        a.bind(string);
        a.mem(&[0x83], 0xba, crate::lstr::LEN_OFF as i32);
        a.bytes(&[0]);
        a.jcc(0x84, no);
        a.jmp(yes);
        a.bind(boolean);
        a.mem(&[0x41, 0x80], 0xbf, lhs + 1);
        a.bytes(&[0]);
        a.jcc(0x84, no);
        a.jmp(yes);
        return;
    }
    if let [Op::Typeof, Op::Const(_), op, _, ..] = &source.jit_ops()[pc + 1..] {
        if let Some(tag) = source.site(pc + 1).typeof_tag {
            if matches!(op, Op::StrictEq | Op::StrictNotEq | Op::EqEq | Op::NotEq) {
                a.load_byte_r15(lhs);
                a.bytes(&[0x3c, 1]);
                a.jcc(0x84, slow); // TDZ
                if tag == 0 {
                    a.bytes(&[0x3c, 8]);
                    a.jcc(0x84, slow); // HTMLDDA
                }
                a.bytes(&[0x3c, tag]);
                let ne = matches!(op, Op::NotEq | Op::StrictNotEq);
                if let Op::JumpIfFalse(t) = source.jit_ops()[pc + 4] {
                    if let Some(&yes) = pcs.get(pc + 5) {
                        a.jcc(if ne { 0x84 } else { 0x85 }, pcs[t as usize]);
                        a.jmp(yes);
                        return;
                    }
                }
                a.bytes(&[
                    0x0f,
                    if ne { 0x95 } else { 0x94 },
                    0xc0,
                    0x0f,
                    0xb6,
                    0xc0,
                    0xc1,
                    0xe0,
                    8,
                    0x83,
                    0xc8,
                    3,
                    0x31,
                    0xd2,
                ]);
                a.store_pair_r13(0);
                a.add_sp(16);
                a.jmp(pcs[pc + 4]);
                return;
            }
        }
    }
    let [rhs, cmp, Op::JumpIfFalse(target), ..] = &source.jit_ops()[pc + 1..] else {
        return;
    };
    let Some(&yes) = pcs.get(pc + 4) else { return };
    let no = pcs[*target as usize];
    let invert = matches!(cmp, Op::NotEq | Op::StrictNotEq);
    let strict = matches!(cmp, Op::StrictEq | Op::StrictNotEq);
    let equality = strict || matches!(cmp, Op::EqEq | Op::NotEq);
    let (equal, different) = if invert { (no, yes) } else { (yes, no) };
    let constant = match *rhs {
        Op::Const(k) => source.constant(k),
        Op::Undef => Some((0, 0)),
        _ => None,
    };
    if let Some((tag @ (0 | 2), _)) = constant.filter(|_| equality && layout.valid) {
        a.load_byte_r15(lhs);
        a.bytes(&[0x3c, 1]); // Empty
        a.jcc(0x84, slow);
        if strict {
            a.bytes(&[0x3c, tag as u8]);
            a.jcc(0x84, equal);
        } else {
            a.bytes(&[0x3c, 2]);
            a.jcc(0x86, equal);
            a.bytes(&[0x3c, 8]);
            a.jcc(0x85, different);
            a.mem(&[0x49, 0x8b], 0x97, lhs + 8);
            a.mem(
                &[0x80],
                0xba,
                (layout.obj_from_rc + layout.obj_ic_plain) as i32,
            );
            a.bytes(&[0]);
            a.jcc(0x84, slow); // Possible HTMLDDA.
        }
        a.jmp(different);
        return;
    }
    if !equality && !matches!(cmp, Op::Lt | Op::Le | Op::Gt | Op::Ge) {
        return;
    }
    let other = match (*rhs, constant) {
        (Op::LoadLocal(s), _) => Some(i32::from(s) * 16),
        (_, Some((4, _))) => None,
        _ => return,
    };
    let non_number = other
        .filter(|_| equality && layout.rc_strong_off == 0)
        .map(|rhs| (a.label(), rhs));
    a.mem(&[0x41, 0x80], 0xbf, lhs);
    a.bytes(&[4]);
    a.jcc(0x85, non_number.map_or(slow, |(label, _)| label));
    if let Some(rhs) = other {
        a.mem(&[0x41, 0x80], 0xbf, rhs);
        a.bytes(&[4]);
        a.jcc(0x85, slow);
    }
    a.mem(&[0xf2, 0x41, 0x0f, 0x10], 0x87, lhs + 8);
    if let Some(off) = other {
        a.mem(&[0x66, 0x41, 0x0f, 0x2e], 0x87, off + 8);
    } else {
        super::numeric_loop::constant(a, 1, constant.unwrap().1);
        a.bytes(&[0x66, 0x0f, 0x2e, 0xc1]);
    }
    // Unordered sets ZF/PF/CF. Only != accepts it.
    if !matches!(cmp, Op::Gt | Op::Ge) {
        a.jcc(0x8a, different);
    }
    a.jcc(
        match cmp {
            Op::Lt => 0x82,
            Op::Le => 0x86,
            Op::Gt => 0x87,
            Op::Ge => 0x83,
            _ => 0x84,
        },
        equal,
    );
    a.jmp(different);

    if let Some((label, rhs)) = non_number {
        // Both equality modes compare two objects by identity and two strings
        // by content. Borrow the locals and leave mixed tags, TDZ, and distinct
        // equal-length string buffers to the ordinary load and comparison.
        a.bind(label);
        a.load_byte_r15(lhs);
        a.mem(&[0x41, 0x38], 0x87, rhs); // cmp [r15+rhs], al
        a.jcc(0x85, slow);
        let compare = a.label();
        a.bytes(&[0x3c, 6]); // string
        a.jcc(0x84, compare);
        a.bytes(&[0x3c, 8]); // object
        a.jcc(0x85, slow);
        a.bind(compare);
        a.mem(&[0x49, 0x8b], 0x8f, lhs + 8); // rcx = lhs payload
        a.mem(&[0x49, 0x8b], 0x97, rhs + 8); // rdx = rhs payload
        a.bytes(&[0x48, 0x39, 0xd1]);
        a.jcc(0x84, equal);
        a.bytes(&[0x3c, 8]);
        a.jcc(0x84, different);
        let len = crate::lstr::LEN_OFF as u8;
        a.bytes(&[0x8b, 0x49, len, 0x3b, 0x4a, len]);
        a.jcc(0x85, different);
        a.jmp(slow);
    }
}

/// RDX contains a borrowed packed property. Follow own data properties in
/// place, without expanding temporary receivers or touching their counts.
/// All misses retry the original receiver. No helper or mutation can run
/// between the first guard and the final use.
pub(super) fn consume_field(
    a: &mut Asm,
    source: &super::Source<'_>,
    layout: &JitLayout,
    pcs: &[usize],
    pc: usize,
    retry: usize,
) -> bool {
    use crate::value::{PACK_BOOL, PACK_NULL, PACK_OBJ, PACK_UNDEFINED};
    let ops = source.jit_ops();
    if matches!(ops[pc], Op::GetMethod(..)) {
        if !guard_method(a, source, layout, pc, false, retry) {
            return false;
        }
        a.jmp(pcs[pc + 3]);
        return true;
    }
    let mut end = pc + 1;
    while matches!(ops.get(end), Some(Op::GetProp(..))) && end + 1 < ops.len() {
        let site = source.site(end);
        if site.own_pair.is_none() && !site.preferred.is_some_and(|s| s.depth == 0) {
            break;
        }
        unpack_object(a, retry);
        if !super::emit_site_word(a, layout, site, None, retry) {
            a.jmp(retry);
            return true;
        }
        end += 1;
    }
    // Compare a numeric stack operand with a borrowed numeric field.
    // Tagged words are NaNs, so unordered comparisons retry before popping.
    if let [cmp @ (Op::Lt | Op::Gt | Op::Le | Op::Ge), Op::JumpIfFalse(t), _, ..] = &ops[end..] {
        a.cmp_byte_r13(-16, 4);
        a.jcc(0x85, retry);
        a.bytes(&[0x66, 0x48, 0x0f, 0x6e, 0xc2]); // xmm0 = field
        a.bytes(&[0x66, 0x41, 0x0f, 0x2e, 0x45, 0xf8]); // field vs lhs
        a.jcc(0x8a, retry);
        let yes = a.label();
        a.jcc(
            match cmp {
                Op::Lt => 0x87,
                Op::Gt => 0x82,
                Op::Le => 0x83,
                _ => 0x86,
            },
            yes,
        );
        a.add_sp(-16);
        a.jmp(pcs[*t as usize]);
        a.bind(yes);
        a.add_sp(-16);
        a.jmp(pcs[end + 2]);
        return true;
    }
    // Branch on links without acquiring and dropping a temporary owner.
    let targets = match &ops[end..] {
        [Op::Not, Op::JumpIfFalse(t), _, ..] => Some((pcs[*t as usize], pcs[end + 2])),
        [Op::JumpIfFalse(t), _, ..] => Some((pcs[end + 1], pcs[*t as usize])),
        _ => None,
    };
    if let Some((yes, no)) = targets {
        a.bytes(&[0x48, 0x89, 0xd0, 0x48, 0xc1, 0xe8, 48, 0x3d]);
        a.bytes(&((PACK_NULL >> 48) as u32).to_le_bytes());
        a.jcc(0x84, no);
        a.bytes(&[0x3d]);
        a.bytes(&((PACK_UNDEFINED >> 48) as u32).to_le_bytes());
        a.jcc(0x84, no);
        // A boolean data field carries its truth value in the low bit.
        // Both paths consume the condition without creating a stack owner.
        let object = a.label();
        a.bytes(&[0x3d]);
        a.bytes(&((PACK_BOOL >> 48) as u32).to_le_bytes());
        a.jcc(0x85, object);
        a.bytes(&[0xf6, 0xc2, 1]); // test dl,1
        a.jcc(0x84, no);
        a.jmp(yes);
        a.bind(object);
        unpack_object_tag(a, retry);
        // HTMLDDA objects are falsy and never ic_plain.
        a.mem(
            &[0x41, 0x80],
            0xba,
            (layout.obj_from_rc + layout.obj_ic_plain) as i32,
        );
        a.bytes(&[0]);
        a.jcc(0x84, retry);
        a.jmp(yes);
        return true;
    }
    if end + 1 < ops.len() && matches!(ops[end], Op::SetPropThisDrop(..) | Op::SetPropLocalDrop(..))
    {
        if let Some(st) = source.site(end).preferred.filter(|s| s.depth == 0) {
            let recv = if let Op::SetPropLocalDrop(slot, ..) = ops[end] {
                super::PropRecv::Slot(slot)
            } else {
                super::PropRecv::This
            };
            super::fast_paths::copy_field(a, layout, recv, st, retry);
            a.jmp(pcs[end + 1]);
            return true;
        }
    }
    if let [Op::GetMethod(..), Op::InlineGuard(..), Op::Pop, Op::StoreLocal(slot), _, ..] =
        &ops[end..]
    {
        if let Some(st) = source.site(end).preferred.filter(|s| s.depth <= 3) {
            if source.site(end + 1).guard.is_some_and(|g| g.argc == 0) {
                unpack_object(a, retry);
                a.bytes(&[0x4d, 0x89, 0xd0]); // retain raw receiver in r8
                if !super::emit_prop_word(a, layout, st, None, retry)
                    || !guard_method(a, source, layout, end, true, retry)
                {
                    a.jmp(retry);
                    return true;
                }
                // The old slot is still owned. Decline if replacing it
                // would need a destructor. No mutation precedes the guards.
                let off = 16 * i32::from(*slot);
                let strong = layout.rc_strong_off as i32;
                let commit = a.label();
                a.load_byte_r15(off);
                a.bytes(&[0x83, 0xf8, 5]);
                a.jcc(0x84, retry);
                a.jcc(0x82, commit);
                a.load_pair_r15(off);
                a.guard_dec_strong_rdx(strong, retry);
                a.bind(commit);
                a.bytes(&[0x4c, 0x89, 0xc2, 0xb8, 8, 0, 0, 0]);
                a.inc_strong_rdx(strong);
                a.store_pair_r15(off);
                a.jmp(pcs[end + 4]);
                return true;
            }
        }
    }
    if let [Op::Const(k), cmp, Op::JumpIfFalse(target), _, ..] = &ops[end..] {
        if matches!(cmp, Op::StrictEq | Op::StrictNotEq | Op::EqEq | Op::NotEq)
            && matches!(source.constant(*k), Some((0 | 2, _)))
        {
            let mut eq = pcs[end + 3];
            let mut ne = pcs[*target as usize];
            if matches!(cmp, Op::StrictNotEq | Op::NotEq) {
                std::mem::swap(&mut eq, &mut ne);
            }
            a.bytes(&[0x48, 0x89, 0xd0, 0x48, 0xc1, 0xe8, 48]);
            if matches!(cmp, Op::EqEq | Op::NotEq) {
                // Loose equality includes undefined and HTMLDDA.
                a.bytes(&[0x3d]);
                a.bytes(&((PACK_OBJ >> 48) as u32).to_le_bytes());
                let primitive = a.label();
                a.jcc(0x85, primitive);
                a.bytes(&[0x48, 0xc1, 0xe2, 16, 0x48, 0xc1, 0xea, 16]);
                a.mem(
                    &[0x80],
                    0xba,
                    (layout.obj_from_rc + layout.obj_ic_plain) as i32,
                );
                a.bytes(&[0]);
                a.jcc(0x84, retry);
                a.jmp(ne);
                a.bind(primitive);
                a.bytes(&[0x3d]);
                a.bytes(&((PACK_UNDEFINED >> 48) as u32).to_le_bytes());
                a.jcc(0x84, eq);
                a.bytes(&[0x3d]);
                a.bytes(&((PACK_NULL >> 48) as u32).to_le_bytes());
            } else {
                let bits = if source.constant(*k) == Some((2, 0)) {
                    PACK_NULL
                } else {
                    PACK_UNDEFINED
                };
                a.bytes(&[0x3d]);
                a.bytes(&((bits >> 48) as u32).to_le_bytes());
            }
            a.jcc(0x84, eq);
            a.jmp(ne);
            return true;
        }
    }
    if end == pc + 1 {
        return false;
    }
    super::clone_packed(a, layout.rc_strong_off as i32);
    a.jmp(pcs[end]);
    true
}

// Read an ordinary own data field into rdx without acquiring an owner.
// On failure set carry. Both arms preserve xmm1 and all operand slots.
pub(super) fn borrow_field(a: &mut Asm, layout: &JitLayout) {
    let [.., flags, value, _] = prop_probe_offsets(layout).unwrap();
    let miss = a.label();
    super::first_entry(a, layout, false, miss);
    super::load_packed(a, flags, value, miss);
    a.bytes(&[0xf8, 0xc3]);
    a.bind(miss);
    a.bytes(&[0xf9, 0xc3]);
}

// Compare an object or scalar with a field of a live binding. Each borrowed
// reference stays rooted by the original frame or property until the
// branch. Any lookup that could invoke JS restarts at the left operand.
pub(super) fn identity(
    a: &mut Asm,
    source: &super::Source<'_>,
    pcs: &[usize],
    pc: usize,
    probes: &super::ProbeAddresses,
) {
    use crate::value::PACK_OBJ;
    let ops = source.jit_ops();
    let [lhs, Op::LoadName(..), Op::GetProp(..), op @ (Op::StrictEq | Op::StrictNotEq), next, ..] =
        &ops[pc..]
    else {
        return;
    };
    let recv = match lhs {
        Op::GetPropThis(..) => super::PropRecv::This,
        Op::GetPropLocal(slot, ..) => super::PropRecv::Slot(*slot),
        Op::LoadLocal(slot) if !source.site(pc).forward_args => super::PropRecv::Slot(*slot),
        _ => return,
    };
    let local = matches!(lhs, Op::LoadLocal(..));
    let name = source.site(pc + 1).cache;
    let right = source.site(pc + 2).cache;
    let left = source.site(pc).cache;
    if name == 0 || right == 0 || (!local && left == 0) {
        return;
    }
    let miss = a.label();
    let probe = |a: &mut Asm, cache: usize, address: usize| {
        a.bytes(&[0x49, 0xb8]); // r8 = cache
        a.bytes(&cache.to_le_bytes());
        a.bytes(&[0x48, 0xb8]);
        a.bytes(&address.to_le_bytes());
        a.bytes(&[0xff, 0xd0]);
    };
    super::emit_prop_receiver(a, recv, miss);
    if local {
        a.bytes(&[0x4c, 0x89, 0xd0, 0x48, 0xc1, 0xe8, 48]); // pointer must fit in the payload
        a.jcc(0x85, miss);
        a.bytes(&[0x48, 0xba]);
        a.bytes(&PACK_OBJ.to_le_bytes());
        a.bytes(&[0x4c, 0x09, 0xd2]); // rdx = packed r10
    } else {
        probe(a, left, probes[super::BORROW_FIELD]);
        a.jcc(0x82, miss);
        // A nonzero finite number has exactly one representation. The
        // object and undefined tags differ only by the sign bit. Also
        // accept null and bool, which have canonical payloads. In
        // particular, symbol equality uses IDs, not allocation addresses.
        use crate::value::{PACK_BOOL, PACK_NULL, PACK_UNDEFINED};
        const _: () = {
            assert!(PACK_OBJ ^ PACK_UNDEFINED == 1 << 63);
            assert!(PACK_BOOL >> 48 == (PACK_NULL >> 48) + 1);
        };
        let comparable = a.label();
        a.bytes(&[0x48, 0x89, 0xd0, 0x48, 0x01, 0xc0]); // discard sign bit
        a.jcc(0x84, miss); // +0 and -0
        a.bytes(&[0x48, 0xc1, 0xe8, 49, 0x3d]); // tag without sign
        a.bytes(&((f64::INFINITY.to_bits() >> 48) as u32).to_le_bytes());
        a.jcc(0x82, comparable);
        a.bytes(&[0x3d]);
        a.bytes(&((PACK_UNDEFINED >> 48) as u32).to_le_bytes());
        a.jcc(0x84, comparable);
        a.bytes(&[0x2d]);
        a.bytes(&((PACK_NULL >> 48) as u32).to_le_bytes());
        a.bytes(&[0x83, 0xf8, 1]);
        a.jcc(0x87, miss);
        a.bind(comparable);
    }
    a.bytes(&[0x66, 0x48, 0x0f, 0x6e, 0xca]); // xmm1 = packed lhs
    probe(a, name, probes[6]);
    a.bytes(&[0x48, 0x85, 0xc0]);
    a.jcc(0x84, miss);
    a.bytes(&[0x49, 0x89, 0xc2]); // r10 = borrowed object binding
    probe(a, right, probes[super::BORROW_FIELD]);
    a.jcc(0x82, miss);
    a.bytes(&[0x66, 0x48, 0x0f, 0x7e, 0xc8, 0x48, 0x39, 0xd0]);
    let equal = matches!(op, Op::StrictEq);
    if let Op::JumpIfFalse(t) = next {
        a.jcc(if equal { 0x85 } else { 0x84 }, pcs[*t as usize]);
        a.jmp(pcs[pc + 5]);
    } else {
        a.bytes(&[0x41, 0xc6, 0x45, 0, 3]); // Bool
        a.bytes(&[0x41, 0x0f, if equal { 0x94 } else { 0x95 }, 0x45, 1]);
        a.add_sp(16);
        a.jmp(pcs[pc + 4]);
    }
    a.bind(miss);
}

/// Unpack a borrowed object field into r10 without creating a temporary
/// owner. The original frame retains the root until all guards succeed.
pub(super) fn unpack_object(a: &mut Asm, retry: usize) {
    a.bytes(&[0x48, 0x89, 0xd0, 0x48, 0xc1, 0xe8, 48]);
    unpack_object_tag(a, retry);
}

// eax already contains the packed tag, rdx still holds the original word.
fn unpack_object_tag(a: &mut Asm, retry: usize) {
    a.bytes(&[0x3d]);
    a.bytes(&((crate::value::PACK_OBJ >> 48) as u32).to_le_bytes());
    a.jcc(0x85, retry);
    a.bytes(&[0x49, 0x89, 0xd2, 0x49, 0xc1, 0xe2, 16, 0x49, 0xc1, 0xea, 16]);
}

/// InlineGuard and Pop can consume a borrowed callee directly. An
/// object receiver has already passed the guard required by sloppy this.
fn guard_method(
    a: &mut Asm,
    source: &super::Source<'_>,
    layout: &JitLayout,
    pc: usize,
    object: bool,
    retry: usize,
) -> bool {
    let ops = source.jit_ops();
    if !matches!(
        ops.get(pc + 1..),
        Some([Op::InlineGuard(..), Op::Pop, _, ..])
    ) {
        return false;
    }
    let Some(guard) = source.site(pc + 1).guard.filter(|g| g.argc == 0) else {
        return false;
    };
    target(a, layout, guard, object, retry)
}

pub(super) fn target(
    a: &mut Asm,
    layout: &JitLayout,
    guard: super::background::Guard,
    object: bool,
    retry: usize,
) -> bool {
    use crate::value::PACK_OBJ;
    // The receiver stays on the operand stack. Match the live callee
    // against the weakly pinned target before eliding its clone/pop.
    let ptr = guard.expected.wrapping_sub(layout.gc_data_off) as u64;
    if ptr >> 48 != 0 {
        return false;
    }
    a.bytes(&[0x48, 0xb8]);
    a.bytes(&(PACK_OBJ | ptr).to_le_bytes());
    a.bytes(&[0x48, 0x39, 0xc2]);
    a.jcc(0x85, retry);
    if guard.check_this && !object {
        a.cmp_byte_r13(-16, 8);
        a.jcc(0x85, retry);
    }
    if guard.env != 0 {
        a.bytes(&[0x48, 0xb8]);
        a.bytes(&guard.env.to_le_bytes());
        a.bytes(&[0x49, 0x39, 0x84, 0x24]);
        a.bytes(&(std::mem::offset_of!(crate::jit::JitCtx, env_raw) as i32).to_le_bytes());
        a.jcc(0x85, retry);
    }
    true
}

#[cfg(test)]
#[test]
fn borrowed_fields_retry_on_accessors_and_non_numeric_comparisons() {
    use crate::{bytecode::Tier, Completion, Engine};
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    engine.set_tier_threshold(8);
    let result = engine
        .eval(
            r#"
        function check(x,o) {
            if (!o.link) return -1;
            if (x < o.link.n) return 1;
            if (x > o.link.n) return 2;
            if (x <= o.link.n && x >= o.link.n) return 3;
            return 4;
        }
        var a={link:{n:1,z:0},z:0}, b={z:0,link:{z:0,n:2}};
        var total=0;
        for(var i=0;i<500;i++) total+=check(1,i%2?a:b);
        var calls=0;
        Object.defineProperty(a.link,"n",{get:function(){calls++;return "5"}});
        var gt=check(6,a), lt=check("10",a), nan=check(NaN,b);
        b.link=null;
        [total,gt,lt,nan,calls,check(1,b)].join("/")
    "#,
            false,
        )
        .unwrap();
    assert!(matches!(result,Completion::Value(ref v) if v=="1000/2/1/4/3/-1"),);
}

/// A stack value can have any producer, including an observable getter.
/// Consume only the resulting primitive and leave the original Typeof
/// instruction as the fallback for objects, BigInts and last owners.
pub(super) fn typeof_stack(a: &mut Asm, tag: u8, cmp: Op, next: usize, slow: usize) {
    let scalar = a.label();
    a.load_byte_r13(-16);
    a.bytes(&[0x3c, 1]);
    a.jcc(0x84, slow);
    a.bytes(&[0x3c, 4]);
    a.jcc(0x86, scalar);
    a.bytes(&[0x3c, 6]);
    a.jcc(0x85, slow);
    a.bytes(&[0x49, 0x8b, 0x55, 0xf8]);
    a.guard_dec_strong_rdx(0, slow);
    a.bind(scalar);
    let ne = matches!(cmp, Op::NotEq | Op::StrictNotEq);
    a.bytes(&[0x3c, tag, 0x0f, if ne { 0x95 } else { 0x94 }, 0xc0]);
    a.bytes(&[0x0f, 0xb6, 0xc0, 0xc1, 0xe0, 8, 0x83, 0xc8, 3, 0x31, 0xd2]);
    a.store_pair_r13(-16);
    a.jmp(next);
}

#[test]
fn borrowed_identity_preserves_coercion_free_equality_and_getter_order() {
    use crate::{bytecode::Tier, Completion, Engine};
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    engine.set_tier_threshold(8);
    let result = engine
        .eval(
            r#"
        var a = {}, b = {}, table = {selected:a};
        function Item(v) { this.tag = v; }
        Item.prototype.matches = function() { return this.tag === table.selected; };
        function branch(o) { if (o.tag !== table.selected) return 0; return 1; }
        function local(x) { return x === table.selected; }
        var o = new Item(a), count = 0;
        for (var i = 0; i < 5000; ++i) {
            o.tag = i % 2 ? a : b;
            if (o.matches()) ++count;
            count += branch(o);
            if (local(o.tag)) ++count;
        }
        var out = [count], log = "";
        function check(x,y) {
            table.selected = y;
            o.tag = x;
            out.push([+o.matches(),branch(o),+local(x)].join(""));
        }
        check(a,b);
        check(-0,0);
        check(NaN,NaN);
        check("ab","a"+"b");
        check(4n,4n);
        check(Symbol.for("k"),Symbol.for("k"));
        check(null,undefined);
        check(true,1);
        check(7,7);
        check(Infinity,Infinity);
        table = Object.create({selected:b});
        o.tag = b;
        out.push(branch(o));
        Object.defineProperty(o,"tag",{get:function(){
            log += "L";
            table = {get selected(){log += "R"; return a;}};
            return a;
        }});
        out.push(branch(o),+o.matches(),log);
        table = {get selected(){ throw "caught"; }};
        try { local(a); } catch (e) {out.push(e);}
        out.join("/")
    "#,
            false,
        )
        .unwrap();
    assert!(matches!(result,Completion::Value(ref v)
        if v=="7500/000/111/000/111/111/111/000/000/111/111/1/1/1/LRLR/caught"));
}
