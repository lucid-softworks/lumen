//! A second, internal entry for small numeric functions. Arguments stay in
//! the caller's operand stack. Numeric writes to own data properties take
//! effect only at commit. A failed guard leaves r8
//! (the matched CallIc), r10 (helper argument) and all owners untouched.
#[path = "numeric_call/branches.rs"]
pub(super) mod branches;
#[path = "numeric_call/classify.rs"]
pub(super) mod classify;
#[path = "numeric_call/closure_sum.rs"]
mod closure_sum;
#[path = "numeric_call/effects.rs"]
mod effects;
#[path = "numeric_call/flow.rs"]
mod flow;
pub(super) use effects::block;
#[path = "numeric_call/forward.rs"]
mod forward;
use super::{prop_probe_offsets, Asm, JitCode, Op, Source};
use crate::{bytecode::CallIc, interpreter::InterpLayout, value::JitLayout};
use std::mem::offset_of;

// Condition for the false edge of an ordered UCOMISD comparison.
// Both users must route unordered operands to their own side exit.
pub(super) fn false_cc(op: Op) -> u8 {
    match op {
        Op::Lt => 0x83,
        Op::Le => 0x87,
        Op::Gt => 0x86,
        Op::Ge => 0x82,
        Op::EqEq | Op::StrictEq => 0x85,
        Op::NotEq | Op::StrictNotEq => 0x84,
        _ => unreachable!(),
    }
}
// The ordinary entry receives (argc << 1) | method. Setting the high bit
// fails that arity check for all entries without a register-only convention.
pub(super) const REGISTER: u32 = 1 << 31;

pub(super) fn dispatch(a: &mut Asm, argc: u16, method: bool, done: usize) {
    let normal = a.label();
    a.bytes(&[0x41, 0xf6, 0x80]);
    a.bytes(&(offset_of!(CallIc, direct) as i32).to_le_bytes());
    a.bytes(&[crate::bytecode::CALL_IC_NUMERIC]);
    a.jcc(0x84, normal);
    // The live, identity-checked callee owns this code through its Chunk.
    a.bytes(&[0x49, 0x8b, 0x80]);
    a.bytes(&(offset_of!(CallIc, code) as i32).to_le_bytes());
    a.bytes(&[0xb9]);
    a.bytes(&(u32::from(argc) * 2 + u32::from(method)).to_le_bytes());
    a.bytes(&[0xff, 0x90]);
    a.bytes(&(offset_of!(JitCode, numeric_entry) as i32).to_le_bytes());
    a.bytes(&[0x85, 0xc0]);
    a.jcc(0x85, done);
    a.bind(normal);
}

// A pure prefix can finish before frame setup even if another path in
// the function is effectful. Accept only a direct undefined return on
// one successor of the first test. Never speculate past that test.
fn early_exit(ops: &[Op]) -> Option<(&[Op], u8)> {
    let branch = ops
        .iter()
        .take(20)
        .position(|op| matches!(op, Op::JumpIfFalse(_)))?;
    let Op::JumpIfFalse(target) = ops[branch] else {
        return None;
    };
    let (test, body) = ops[..branch].split_last()?;
    let cc = condition(test)?;
    if matches!(ops.get(target as usize), Some(Op::ReturnUndef)) {
        Some((body, cc))
    } else if matches!(ops.get(branch + 1), Some(Op::ReturnUndef)) {
        Some((body, cc ^ 1))
    } else {
        None
    }
}

fn condition(test: &Op) -> Option<u8> {
    Some(match test {
        Op::Lt => 0x82,
        Op::Le => 0x86,
        Op::Gt => 0x87,
        Op::Ge => 0x83,
        Op::EqEq | Op::StrictEq => 0x84,
        Op::NotEq | Op::StrictNotEq => 0x85,
        _ => return None,
    })
}

// A strict identity test at method entry can return a constant without
// touching the rest of the function. The other branch may run arbitrary JS.
// Return the identity required for the fast edge, and its boolean result.
fn identity_exit(source: &Source<'_>) -> Option<(bool, bool)> {
    let ops = source.jit_ops();
    let [Op::GetPropThis(..), Op::LoadLocal(0), op, Op::JumpIfFalse(target), ..] = ops else {
        return None;
    };
    let equal = match op {
        Op::StrictEq => true,
        Op::StrictNotEq => false,
        _ => return None,
    };
    for (at, required) in [(*target as usize, !equal), (4, equal)] {
        if let Some([Op::Const(k), Op::Return, ..]) = ops.get(at..) {
            match source.constant(*k) {
                Some((0x003, _)) => return Some((required, false)),
                Some((0x103, _)) => return Some((required, true)),
                _ => {}
            }
        }
    }
    None
}

pub(super) fn emit(
    a: &mut Asm,
    source: &Source<'_>,
    layout: &JitLayout,
    ilayout: &InterpLayout,
) -> Option<usize> {
    if ilayout.valid {
        if let Some(start) = closure_sum::emit(a, source) {
            return Some(start);
        }
    }
    let argc = source.numeric_arity()?;
    let ops = source.jit_ops();
    if argc > 4 || !ilayout.valid {
        return None;
    }
    let forward_char = argc == 0
        && matches!(
            ops,
            [
                Op::LoadThis,
                Op::GetMethod(..),
                Op::GetPropThis(..),
                Op::CallWithThis(1, _),
                Op::Return,
                ..
            ]
        )
        && [1, 2, 3].iter().all(|&pc| source.site(pc).cache != 0);
    let ascii_sites = (argc == 1)
        .then(|| super::string_call::ascii_return(source))
        .flatten();
    let ascii = ascii_sites.is_some();
    let table = if argc != 0 {
        classify::table(source)
    } else {
        None
    };
    let flow = match source {
        Source::Live(chunk) if table.is_none() => branches::depths(chunk, argc),
        _ => None,
    };
    let early = (flow.is_none() && table.is_none())
        .then(|| early_exit(ops))
        .flatten();
    let empty = matches!(ops, [Op::ReturnUndef]);
    let arms = if flow.is_none() && early.is_none() && table.is_none() && argc > 0 {
        forward::arms(source, argc)
    } else {
        Vec::new()
    };
    let nested = !arms.is_empty();
    let effects = if flow.is_none() && early.is_none() && !nested && table.is_none() {
        effects::Plan::build(source, argc, layout)
    } else {
        None
    };
    let extended = match source {
        Source::Live(chunk)
            if flow.is_none()
                && early.is_none()
                && !nested
                && table.is_none()
                && effects.is_none() =>
        {
            flow::analyze(chunk, argc)
        }
        _ => None,
    };
    let identity = if argc == 1
        && flow.is_none()
        && early.is_none()
        && !nested
        && table.is_none()
        && effects.is_none()
        && extended.is_none()
    {
        identity_exit(source)
    } else {
        None
    };
    let mut setter = None;
    // On a true own boolean the RHS of || is unreachable. A false
    // value, getter, or any other type resumes at the original call.
    let mut first = 0;
    if effects.is_none() && !nested && table.is_none() && early.is_none() {
        if let [Op::GetPropLocal(..) | Op::GetPropThis(..), Op::JumpIfTruePeek(t), ..] = ops {
            if *t > 1 && matches!(ops.get(*t as usize), Some(Op::JumpIfFalse(_))) {
                first = *t as usize + 1;
            }
        }
    }
    // A terminal numeric comparison returns a boolean, unlike a branch
    // inside an arithmetic expression. Keep both operands live through
    // the ownership checks and materialize the boolean only at commit.
    let mut comparison = None;
    let mut indexed = false;
    let tail = &ops[first..];
    let body = match tail {
        _ if ascii || forward_char || identity.is_some() => &ops[..0],
        _ if flow.is_some() => ops,
        _ if effects.is_some() || extended.is_some() => &ops[..0],
        [body @ .., Op::SetElemDrop, Op::ReturnUndef]
            if first + body.len() <= 26 && !nested && early.is_none() && table.is_none() =>
        {
            indexed = true;
            body
        }
        _ if first != 0 => {
            &tail[..tail
                .iter()
                .take(21)
                .position(|op| matches!(op, Op::Return))?]
        }
        _ if nested || empty || table.is_some() => &ops[..0],
        _ if early.is_some() => early?.0,
        [body @ .., store @ (Op::SetPropThisDrop(..) | Op::SetPropLocalDrop(..)), Op::ReturnUndef]
            if ops.len() <= 26 && source.site(body.len()).cache != 0 =>
        {
            setter = Some(*store);
            body
        }
        [body @ .., test, Op::Return, Op::ReturnUndef]
            if ops.len() <= 20 && condition(test).is_some() =>
        {
            comparison = condition(test);
            body
        }
        [body @ .., Op::Return, Op::ReturnUndef] if ops.len() <= 20 => body,
        _ => return None,
    };
    let offsets = prop_probe_offsets(layout)?;
    if extended.is_some() && layout.entry_accessor != layout.entry_writable {
        return None;
    }
    let strong = offsets[10];
    let depth_off = i32::try_from(ilayout.depth).ok()?;
    let tick = i32::try_from(ilayout.gc_tick).ok()?;
    let mut depth =
        u8::from(forward_char || ascii || table.is_some() || flow.is_some() || extended.is_some());
    let returns_this = effects.as_ref().is_some_and(|plan| plan.returns_this);
    let mut reads_this = forward_char
        || ascii
        || (effects.is_some() && (argc == 0 || returns_this))
        || extended.as_ref().is_some_and(|p| p.reads_this);
    let mut objects = extended.as_ref().map_or(
        u8::from(effects.is_some() && !returns_this && argc == 1),
        |p| p.objects,
    );
    if identity.is_some() {
        reads_this = true;
        objects = 1;
    }
    let mut numbers = 0u8;
    if first != 0 {
        match ops[0] {
            Op::GetPropLocal(s, ..) if (s as usize) < argc => objects |= 1 << s,
            Op::GetPropThis(..) => reads_this = true,
            _ => return None,
        }
    }
    match setter {
        Some(Op::SetPropLocalDrop(s, ..)) if (s as usize) < argc => objects |= 1 << s,
        Some(Op::SetPropThisDrop(..)) => reads_this = true,
        Some(_) => return None,
        None => {}
    }
    // Track direct field producers. Only a guarded own data field can
    // supply a borrowed object to an indexed read. Arithmetic and element
    // reads produce numbers and clear the corresponding producer.
    let mut producers = [None; 6];
    let mut view_fields = 0u32;
    for (pc, &op) in (if flow.is_some() { &[] } else { body }).iter().enumerate() {
        if matches!(op, Op::GetElem) && depth >= 2 {
            view_fields |= 1u32 << producers[depth as usize - 2]?;
        }
        match op {
            Op::LoadName(..) if first == 0 && argc == 0 && body.len() == 1 && setter.is_none() => {
                depth += 1
            }
            Op::LoadLocal(s) if (s as usize) < argc => {
                numbers |= 1 << s;
                depth += 1;
            }
            Op::GetPropLocal(s, ..) if (s as usize) < argc => {
                objects |= 1 << s;
                depth += 1;
            }
            Op::Const(k) if source.jit_const_num(k).is_some() => depth += 1,
            Op::GetPropThis(..) => {
                reads_this = true;
                depth += 1;
            }
            Op::GetElem
            | Op::Add
            | Op::Sub
            | Op::Mul
            | Op::Div
            | Op::BitAnd
            | Op::BitOr
            | Op::BitXor
            | Op::Shl
            | Op::Shr
            | Op::UShr
                if depth >= 2 =>
            {
                depth -= 1
            }
            _ => return None,
        }
        if depth > 6 {
            return None;
        }
        producers[depth as usize - 1] =
            matches!(op, Op::GetPropLocal(..) | Op::GetPropThis(..)).then_some(pc);
    }
    let result_depth = if indexed {
        view_fields |= 1u32 << producers[0]?;
        3
    } else if empty || nested || effects.is_some() || identity.is_some() {
        0
    } else if early.is_some() || comparison.is_some() {
        2
    } else {
        1
    };
    if depth != result_depth || objects & numbers != 0 {
        return None;
    }
    let start = a.code.len();
    let miss = a.label();
    if let Some(caches) = ascii_sites {
        // A forwarding method passes its borrowed receiver in r11 and
        // numeric argument in xmm0. Only return a number on pure success.
        let normal = a.label();
        a.bytes(&[0x81, 0xf9]);
        a.bytes(&forward::CHARACTER.to_le_bytes());
        a.jcc(0x85, normal);
        super::string_call::borrowed_ascii(a, caches, layout, ilayout, offsets, None, miss);
        a.bytes(&[0xb8, 1, 0, 0, 0, 0xc3]);
        a.bind(normal);
    }
    if argc == 0 {
        forward::predicate(a, source, layout, offsets, early, miss);
    }
    // SysV reserves xmm6 for the numeric argument and xmm7 for a caller
    // temporary. The checked body uses xmm0..5 only. Both conventions share
    // the same comparisons, coercion exits and arithmetic.
    let registers = (argc == 1
        && comparison.is_none()
        && !reads_this
        && objects == 0
        && table.is_none()
        && extended.is_none()
        && !empty
        && !nested
        && !indexed
        && setter.is_none()
        && early.is_none()
        && first == 0)
        .then(|| a.label());
    if let Some(entry) = registers {
        a.bytes(&[0x81, 0xf9]);
        a.bytes(&REGISTER.to_le_bytes());
        a.jcc(0x84, entry);
    }
    let callee = -16 * (argc as i32 + 1);
    let receiver = callee - 16;
    a.bytes(&[0x89, 0xc8, 0xd1, 0xe8, 0x83, 0xf8, argc as u8]); // eax=ecx>>1
    a.jcc(0x85, miss);
    if reads_this {
        a.bytes(&[0xf6, 0xc1, 1]);
        a.jcc(0x84, miss);
        a.cmp_byte_r13(receiver, 8);
        a.jcc(0x85, miss);
    }
    // Unused arguments must still be numbers. Object arguments stay
    // rooted in their slots until all data and ownership guards pass.
    let argument = |i: usize| callee + 16 * (i as i32 + 1);
    // Empty functions also accept object arguments. A primitive-only
    // invocation can still use the ordinary entry if this guard misses.
    if empty || nested {
        objects = (1 << argc) - 1;
    }
    let borrowed = (0..argc).filter(|i| objects & (1 << i) != 0);
    for i in 0..argc {
        // The classifier proved the returned value independent of the
        // remaining arguments. They may be any non-owning primitives.
        if table.is_some() && i != 0 {
            a.cmp_byte_r13(argument(i), 4);
            a.jcc(0x87, miss);
            continue;
        }
        a.cmp_byte_r13(argument(i), if objects & (1 << i) != 0 { 8 } else { 4 });
        a.jcc(0x85, miss);
    }
    if let Some(entry) = registers {
        a.bytes(&[0xf2, 0x41, 0x0f, 0x10, 0x75, 0xf8]); // xmm6 = first argument
        a.bind(entry);
    }
    if let Some(caches) = ascii_sites {
        super::string_call::borrowed_ascii(
            a,
            caches,
            layout,
            ilayout,
            offsets,
            Some(receiver),
            miss,
        );
    } else if forward_char {
        forward::character(a, source, layout, offsets, receiver, miss);
    }
    if let Some((required, _)) = identity {
        // Only object arguments reach this point. Compare against the live
        // packed field, including the tag. A different tag cannot be ===.
        own_entry(
            a,
            layout,
            offsets,
            source.site(0).cache,
            Some(receiver),
            miss,
        );
        a.mem(&[0x49, 0x8b], 0x95, argument(0) + 8); // rdx = argument
        a.bytes(&[0x49, 0x89, 0xd1, 0x49, 0xc1, 0xe9, 48]); // reject a pointer wider than the payload
        a.jcc(0x85, miss);
        a.bytes(&[0x49, 0xb9]);
        a.bytes(&crate::value::PACK_OBJ.to_le_bytes());
        a.bytes(&[0x4c, 0x09, 0xca]); // or rdx,r9
        a.mem(&[0x48, 0x39], 0x90, offsets[9]);
        a.jcc(if required { 0x85 } else { 0x84 }, miss);
    }
    let table_label = table.as_ref().map(|_| {
        let label = a.label();
        classify::lookup(a, argument(0), label, miss);
        label
    });
    if let Some(plan) = &effects {
        plan.guard(
            a,
            layout,
            if reads_this { receiver } else { argument(0) },
            miss,
        );
    }
    if first != 0 {
        let offset = match ops[0] {
            Op::GetPropLocal(s, ..) => argument(s as usize),
            _ => receiver,
        };
        own_entry(a, layout, offsets, source.site(0).cache, Some(offset), miss);
        a.bytes(&[0x48, 0xba]);
        a.bytes(&(crate::value::PACK_BOOL | 1).to_le_bytes());
        a.mem(&[0x48, 0x39], 0x90, offsets[9]);
        a.jcc(0x85, miss);
    }
    depth = 0;
    let labels: Vec<_> = flow.iter().flatten().map(|_| a.label()).collect();
    let finish = a.label();
    for (pc, &op) in body.iter().enumerate() {
        if let Some(depths) = &flow {
            a.bind(labels[pc]);
            let Some(d) = depths[pc] else { continue };
            depth = d;
        }
        match op {
            Op::Neg => branches::negate(a, depth - 1),
            Op::Undef => a.jmp(labels[branches::undefined_successor(body, pc).unwrap()]),
            Op::Jump(target) => a.jmp(labels[target as usize]),
            Op::Return => a.jmp(finish),
            Op::Lt
            | Op::Le
            | Op::Gt
            | Op::Ge
            | Op::EqEq
            | Op::NotEq
            | Op::StrictEq
            | Op::StrictNotEq => {
                let Op::JumpIfFalse(target) = body[pc + 1] else {
                    unreachable!()
                };
                branches::branch(a, op, depth, labels[target as usize]);
            }
            Op::LoadName(..) => {
                // The identity-checked callee keeps this exact environment alive.
                // Test its generation before dereferencing the cached binding.
                a.mem(&[0x49, 0x8b], 0x90, offset_of!(CallIc, binding) as i32);
                a.bytes(&[0x48, 0x85, 0xd2]);
                a.jcc(0x84, miss);
                a.mem(&[0x49, 0x8b], 0x80, offset_of!(CallIc, env) as i32);
                a.mem(&[0x8b], 0x80, layout.scope_gen as i32);
                a.mem(&[0x41, 0x3b], 0x80, offset_of!(CallIc, binding_gen) as i32);
                a.jcc(0x85, miss);
                a.mem(&[0x80], 0xba, layout.binding_init as i32);
                a.bytes(&[0]);
                a.jcc(0x84, miss);
                a.mem(&[0x80], 0xba, layout.binding_value as i32);
                a.bytes(&[4]);
                a.jcc(0x85, miss);
                a.mem(&[0xf2, 0x0f, 0x10], 0x82, (layout.binding_value + 8) as i32);
                depth += 1;
            }
            Op::LoadLocal(_) if registers.is_some() => {
                a.bytes(&[0x0f, 0x28, 0xc6 | depth << 3]);
                depth += 1;
            }
            Op::LoadLocal(s) => {
                a.bytes(&[0xf2, 0x41, 0x0f, 0x10, 0x85 | depth << 3]);
                a.bytes(&(callee + 24 + 16 * i32::from(s)).to_le_bytes());
                depth += 1;
            }
            Op::Const(k) => {
                super::numeric_loop::constant(a, depth, source.jit_const_num(k).unwrap());
                depth += 1;
            }
            Op::GetPropThis(..) | Op::GetPropLocal(..) => {
                let recv = match op {
                    Op::GetPropLocal(slot, ..) => argument(slot as usize),
                    _ => receiver,
                };
                let cache = source.site(first + pc).cache;
                if view_fields & (1 << pc) != 0 {
                    object_field(a, layout, offsets, cache, Some(recv), depth, miss);
                } else if comparison.is_some() {
                    predicate_field(a, layout, offsets, cache, recv, depth, miss);
                } else {
                    field(a, layout, offsets, cache, Some(recv), depth, miss);
                }
                depth += 1;
            }
            Op::GetElem => {
                depth -= 1;
                super::typed::expression(a, layout, depth - 1, miss);
            }
            Op::BitAnd | Op::BitOr | Op::BitXor | Op::Shl | Op::Shr | Op::UShr => {
                depth -= 1;
                a.bytes(&[0x89, 0xca]); // preserve the method flag across the shift count
                a.checked_bitop(&op, depth - 1, depth, depth - 1, miss);
                a.bytes(&[0x89, 0xd1]);
            }
            _ => {
                depth -= 1;
                let opcode = match op {
                    Op::Add => 0x58,
                    Op::Sub => 0x5c,
                    Op::Mul => 0x59,
                    _ => 0x5e,
                };
                a.bytes(&[0xf2, 0x0f, opcode, 0xc0 | (depth - 1) << 3 | depth]);
            }
        }
    }
    if let Some(plan) = &extended {
        plan.emit(a, argc, layout, offsets, miss);
    }
    if comparison.is_some() {
        a.bytes(&[0x66, 0x0f, 0x2e, 0xc1]); // ucomisd xmm0,xmm1
        a.jcc(0x8a, miss); // unordered inputs use JS comparison semantics
    }
    if let Some((_, cc)) = early {
        a.bytes(&[0x66, 0x0f, 0x2e, 0xc1]); // ucomisd xmm0,xmm1
        a.jcc(0x8a, miss); // unordered comparisons must use JS semantics
        a.jcc(cc, miss);
    }
    if let Some(store) = setter {
        let target = match store {
            Op::SetPropLocalDrop(s, ..) => argument(s as usize),
            _ => receiver,
        };
        // Never overwrite an owner or an accessor. Both the old and
        // new values must be plain numbers, with NaNs left to packing.
        a.bytes(&[0x66, 0x0f, 0x2e, 0xc0]);
        a.jcc(0x8a, miss);
        field(
            a,
            layout,
            offsets,
            source.site(body.len()).cache,
            Some(target),
            1,
            miss,
        );
        a.mem(&[0xf6], 0x80, offsets[8]);
        a.bytes(&[crate::value::PROP_WRITABLE as u8]);
        a.jcc(0x84, miss);
        a.bytes(&[0x66, 0x48, 0x0f, 0x6e, 0xc8]); // xmm1=guarded entry
    }
    if nested {
        forward::emit(a, &arms, layout, offsets, miss);
    }
    a.bind(finish);
    if registers.is_some() {
        let ordinary = a.label();
        a.bytes(&[0x85, 0xc9]);
        a.jcc(0x89, ordinary); // jns
        a.bytes(&[0xb8, 1, 0, 0, 0, 0xc3]); // xmm0 is live, caller commits the tick
        a.bind(ordinary);
    }
    poll(a, depth_off, tick, miss);
    // Count each elided call, including an intrinsic inside a forwarded leaf.
    let additional_calls = if forward_char {
        2
    } else {
        u32::from(nested || ascii)
    };
    for extra in 1..=additional_calls {
        a.mem(&[0x41, 0x81], 0xbb, depth_off);
        a.bytes(&(crate::interpreter::MAX_EVAL_DEPTH - extra).to_le_bytes());
        a.jcc(0x83, miss);
        a.bytes(&[0xff, 0xc0, 0xa9]);
        a.bytes(&crate::interpreter::GC_CALL_POLL_MASK.to_le_bytes());
        a.jcc(0x84, miss);
    }
    a.bytes(&[0x49, 0x8b, 0x95]);
    a.bytes(&(callee + 8).to_le_bytes()); // rdx=callee RcBox
    a.bytes(&[0x48, 0x83, 0xba]);
    a.bytes(&strong.to_le_bytes());
    a.bytes(&[1]);
    a.jcc(0x86, miss);
    if let Some(plan) = effects.as_ref().filter(|p| p.returns_this) {
        // Only the callee is released. The existing receiver owner is
        // already in the result slot, even when it is the last reference.
        a.mem(&[0x41, 0x89], 0x83, tick);
        a.mem(&[0x48, 0xff], 0x8a, strong);
        plan.commit(a, layout);
        a.add_sp(callee as i8);
        a.bytes(&[0xb8, 1, 0, 0, 0, 0xc3]);
        a.bind(miss);
        a.bytes(&[0x31, 0xc0, 0xc3]);
        return Some(start);
    }
    // A decrement is drop-free only while another strong owner remains.
    // If two inputs alias, use the regular call to handle their combined
    // count. Nothing below can invoke JS between checking and committing.
    for i in borrowed.clone() {
        a.mem(&[0x4d, 0x8b], 0x8d, argument(i) + 8); // r9 = argument RcBox
        a.bytes(&[0x49, 0x39, 0xd1]); // compare with callee
        a.jcc(0x84, miss);
        for j in borrowed.clone().take_while(|&j| j < i) {
            a.mem(&[0x4d, 0x39], 0x8d, argument(j) + 8);
            a.jcc(0x84, miss);
        }
        a.mem(&[0x49, 0x83], 0xb9, strong);
        a.bytes(&[1]);
        a.jcc(0x86, miss);
    }
    if objects != 0 {
        a.bytes(&[0x4d, 0x89, 0xe9]); // r9 = argument top before popping this
    }
    let plain = a.label();
    let pop_this = a.label();
    a.bytes(&[0xf6, 0xc1, 1]);
    let no_receiver = a.label();
    let undefined = a.label();
    let commit = a.label();
    a.jcc(0x84, if indexed { no_receiver } else { plain });
    a.cmp_byte_r13(receiver, 0);
    a.jcc(0x84, if indexed { undefined } else { pop_this });
    a.cmp_byte_r13(receiver, 8);
    a.jcc(0x85, miss);
    a.bytes(&[0x49, 0x8b, 0x8d]);
    a.bytes(&(receiver + 8).to_le_bytes());
    a.bytes(&[0x48, 0x39, 0xd1]);
    a.jcc(0x84, miss); // avoid decrementing the same owner twice
    a.bytes(&[0x48, 0x83, 0xb9]);
    a.bytes(&strong.to_le_bytes());
    a.bytes(&[1]);
    a.jcc(0x86, miss);
    for i in borrowed.clone() {
        a.mem(&[0x49, 0x39], 0x8d, argument(i) + 8); // compare with receiver
        a.jcc(0x84, miss);
    }
    if indexed {
        // Encode a missing receiver as zero and undefined as one.
        // A real RcBox is aligned. No fallible work follows the store.
        a.jmp(commit);
        a.bind(no_receiver);
        a.bytes(&[0x31, 0xc9]);
        a.jmp(commit);
        a.bind(undefined);
        a.bytes(&[0xb9, 1, 0, 0, 0]);
        a.bind(commit);
        super::typed::leaf_store(a, layout, miss);
        a.bytes(&[0x48, 0x83, 0xf9, 1]);
        a.jcc(0x82, plain);
        a.jcc(0x84, pop_this);
    }
    a.bytes(&[0x48, 0xff, 0x89]);
    a.bytes(&strong.to_le_bytes());
    a.bind(pop_this);
    a.add_sp(-16);
    a.bind(plain);
    for i in borrowed {
        a.mem(&[0x49, 0x8b], 0x89, argument(i) + 8); // rcx = argument RcBox
        a.mem(&[0x48, 0xff], 0x89, strong);
    }
    a.bytes(&[0x41, 0x89, 0x83]);
    a.bytes(&tick.to_le_bytes());
    a.bytes(&[0x48, 0xff, 0x8a]);
    a.bytes(&strong.to_le_bytes());
    a.add_sp(-16 * (argc as i8));
    if let Some(plan) = &extended {
        plan.commit(a, offsets[9]);
    }
    if setter.is_some() {
        // All guards passed. The owner checks leave the receiver alive
        // and no code can run or move its entries before this write.
        a.bytes(&[0x66, 0x48, 0x0f, 0x7e, 0xc8]);
        a.mem(&[0xf2, 0x0f, 0x11], 0x80, offsets[9]);
    }
    if let Some(plan) = &effects {
        plan.commit(a, layout);
    }
    if extended.as_ref().is_some_and(|p| p.undefined)
        || effects.is_some()
        || indexed
        || empty
        || nested
        || early.is_some()
        || setter.is_some()
    {
        a.bytes(&[0x41, 0xc6, 0x45, 0xf0, 0]); // Value::Undefined
    } else if let Some((_, result)) = identity {
        a.bytes(&[
            0x41,
            0xc6,
            0x45,
            0xf0,
            3,
            0x41,
            0xc6,
            0x45,
            0xf1,
            u8::from(result),
        ]);
    } else if let Some(cc) = comparison {
        // No call or floating-point operation since the ordered check.
        a.bytes(&[0x66, 0x0f, 0x2e, 0xc1, 0x0f, cc + 0x10, 0xc0]); // setcc al
        a.bytes(&[0x41, 0xc6, 0x45, 0xf0, 3, 0x41, 0x88, 0x45, 0xf1]);
    } else if table.is_some() {
        // Value::Bool has its payload at byte one of the first word.
        a.bytes(&[0x41, 0xc1, 0xe1, 8, 0x41, 0x83, 0xc9, 3]);
        a.bytes(&[0x4d, 0x89, 0x4d, 0xf0, 0x49, 0xc7, 0x45, 0xf8, 0, 0, 0, 0]);
    } else {
        a.bytes(&[
            0x49, 0xc7, 0x45, 0xf0, 4, 0, 0, 0, 0xf2, 0x41, 0x0f, 0x11, 0x45, 0xf8,
        ]);
    }
    a.bytes(&[0xb8, 1, 0, 0, 0, 0xc3]);
    a.bind(miss);
    a.bytes(&[0x31, 0xc0, 0xc3]);
    if let Some((label, bytes)) = table_label.zip(table) {
        a.bind(label);
        a.bytes(&bytes);
    }
    Some(start)
}

/// On success r11 holds the interpreter and eax the next GC tick.
/// Commit that tick only after all other guards have passed.
pub(super) fn poll(a: &mut Asm, depth_off: i32, tick: i32, miss: usize) {
    // Keep the normal call's depth limit and GC polling cadence. The helper
    // owns the polling call, including any collection or exception it raises.
    a.bytes(&[0x4d, 0x8b, 0x5c, 0x24, 0x48]); // r11=interp
    a.bytes(&[0x41, 0x81, 0xbb]);
    a.bytes(&depth_off.to_le_bytes());
    a.bytes(&crate::interpreter::MAX_EVAL_DEPTH.to_le_bytes());
    a.jcc(0x83, miss);
    a.bytes(&[0x41, 0x8b, 0x83]);
    a.bytes(&tick.to_le_bytes());
    a.bytes(&[0xff, 0xc0, 0xa9]);
    a.bytes(&crate::interpreter::GC_CALL_POLL_MASK.to_le_bytes());
    a.jcc(0x84, miss);
}

// The owning object remains rooted and no JS can run until the
// returned packed object word has been consumed or discarded.
pub(super) fn object_field(
    a: &mut Asm,
    layout: &JitLayout,
    offsets: [i32; 11],
    cache: usize,
    recv: Option<i32>,
    dst: u8,
    miss: usize,
) {
    own_entry(a, layout, offsets, cache, recv, miss);
    a.mem(&[0x48, 0x8b], 0x90, offsets[9]);
    a.bytes(&[0x66, 0x48, 0x0f, 0x6e, 0xc2 | dst << 3]); // borrowed packed word
    a.bytes(&[0x48, 0xc1, 0xea, 48, 0x81, 0xfa]);
    a.bytes(&((crate::value::PACK_OBJ >> 48) as u32).to_le_bytes());
    a.jcc(0x85, miss);
}

// Many predicates inspect a common slot of otherwise unrelated records.
// Check the complete live key when the leading shape differs. No stack
// owner changes until the caller commits the result.
fn predicate_field(
    a: &mut Asm,
    layout: &JitLayout,
    offsets: [i32; 11],
    cache: usize,
    receiver: i32,
    dst: u8,
    miss: usize,
) {
    let [.., flags, value, _] = offsets;
    let restore = a.label();
    let decode = a.label();
    // first_entry takes r8=cache, r10=receiver. Preserve the call cache,
    // slow-path argument and calling convention across either outcome.
    a.bytes(&[0x41, 0x50, 0x41, 0x52, 0x51]);
    a.mem(&[0x4d, 0x8b], 0x95, receiver + 8);
    a.bytes(&[0x49, 0xb8]);
    a.bytes(&(cache as u64).to_le_bytes());
    super::first_entry(a, layout, false, restore);
    a.bytes(&[0x59, 0x41, 0x5a, 0x41, 0x58]);
    a.jmp(decode);
    a.bind(restore);
    a.bytes(&[0x59, 0x41, 0x5a, 0x41, 0x58]);
    a.jmp(miss);
    a.bind(decode);
    a.mem(&[0xf6], 0x80, flags);
    a.bytes(&[crate::value::PROP_ACCESSOR as u8]);
    a.jcc(0x85, miss);
    a.mem(&[0xf2, 0x0f, 0x10], 0x80 | dst << 3, value);
    a.bytes(&[0x66, 0x0f, 0x2e, 0xc0 | dst << 3 | dst]);
    a.jcc(0x8a, miss);
}

// Own numeric field only. A cold or polymorphic miss lets the
// ordinary callee populate its cache. No accessor can run inside this entry.
pub(super) fn field(
    a: &mut Asm,
    layout: &JitLayout,
    offsets: [i32; 11],
    cache: usize,
    receiver: Option<i32>,
    dst: u8,
    miss: usize,
) {
    own_entry(a, layout, offsets, cache, receiver, miss);
    a.bytes(&[0xf2, 0x0f, 0x10, 0x80 | dst << 3]);
    a.bytes(&offsets[9].to_le_bytes());
    a.bytes(&[0x66, 0x0f, 0x2e, 0xc0 | dst << 3 | dst]);
    a.jcc(0x8a, miss); // packed tags and NaNs
}

// On success rax points at the guarded data entry and r11 at the object body.
pub(super) fn own_entry(
    a: &mut Asm,
    layout: &JitLayout,
    offsets: [i32; 11],
    cache: usize,
    receiver: Option<i32>,
    miss: usize,
) {
    if let Some(receiver) = receiver {
        a.mem(&[0x4d, 0x8b], 0x9d, receiver + 8);
    }
    own_entry_tag::<{ crate::bytecode::PROP_IC_WAYS }>(
        a,
        layout,
        offsets,
        cache,
        layout.exotic_none_tag,
        miss,
    );
}

// r11 is a borrowed receiver. Only callers that have already established
// a primitive string receiver may request the String prototype tag.
pub(super) fn own_entry_tag<const WAYS: usize>(
    a: &mut Asm,
    layout: &JitLayout,
    offsets: [i32; 11],
    cache: usize,
    tag: u8,
    miss: usize,
) {
    a.bytes(&[0x49, 0xb9]); // r9=callee property cache
    a.bytes(&(cache as u64).to_le_bytes());
    own_entry_tag_r9::<WAYS>(a, layout, offsets, tag, miss);
}

/// As above with the site's cache address already in r9.
pub(super) fn own_entry_tag_r9<const WAYS: usize>(
    a: &mut Asm,
    layout: &JitLayout,
    offsets: [i32; 11],
    tag: u8,
    miss: usize,
) {
    use crate::bytecode::{IC_OFF_DEPTH, IC_OFF_RECV_SHAPE, IC_OFF_SLOT};
    let [body, exotic, plain, shape, _, entries, len, size, flags, _, _] = offsets;
    a.mem(&[0x4d, 0x8d], 0x9b, body); // r11 = object body
    a.ordinary(3, plain, exotic, tag, miss);
    // A Rust cache hit in a secondary way need not change the first way.
    // Select the matching cell before using either its depth or its slot.
    // Single-cell sites (instanceof) must never step to the next cell.
    const STRIDE: usize = size_of::<std::cell::Cell<crate::bytecode::IcState>>();
    const _: () = assert!(STRIDE <= i8::MAX as usize);
    a.mem(&[0x41, 0x8b], 0x83, shape);
    let found = a.label();
    for way in 0..WAYS {
        a.mem(&[0x41, 0x39], 0x81, IC_OFF_RECV_SHAPE as i32);
        if way + 1 == WAYS {
            a.jcc(0x85, miss);
        } else {
            a.jcc(0x84, found);
            a.bytes(&[0x49, 0x83, 0xc1, STRIDE as u8]); // add r9, stride
        }
    }
    a.bind(found);
    a.mem(&[0x41, 0x80], 0xb9, IC_OFF_DEPTH as i32);
    a.bytes(&[0]);
    a.jcc(0x85, miss);
    a.mem(&[0x41, 0x8b], 0x81, IC_OFF_SLOT as i32);
    a.mem(&[0x49, 0x39], 0x83, len);
    a.jcc(0x86, miss);
    a.bytes(&[0x48, 0x69, 0xc0]);
    a.bytes(&size.to_le_bytes());
    a.add_entries(layout, entries);
    a.bytes(&[0xf6, 0x80]);
    a.bytes(&flags.to_le_bytes());
    a.bytes(&[crate::value::PROP_ACCESSOR as u8]);
    a.jcc(0x85, miss);
}
