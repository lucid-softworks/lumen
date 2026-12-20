//! SysV leaf code. rdi = records, rsi = globals, rdx = frame,
//! r8d = next record, r9d = depth left, r10d = remaining work,
//! r11 = saved native stack pointer for a non-local speculative exit.
//! Only eax and ecx are temporaries. Native calls push one return address.
use super::*;
use crate::bytecode::UpdKind;
#[cfg(lumen_arm64)]
use crate::jit::kernels::integer::Asm;
#[cfg(lumen_x64)]
use crate::jit::x64::Asm;

pub(super) fn load(a: &mut Asm, slot: usize) {
    a.mem(&[0x8b], 0x82, (4 * slot) as i32)
}
pub(super) fn save(a: &mut Asm, slot: usize) {
    a.mem(&[0x89], 0x82, (4 * slot) as i32)
}
fn put(a: &mut Asm, slot: usize, x: u32) {
    a.mem(&[0xc7], 0x82, (4 * slot) as i32);
    a.bytes(&x.to_le_bytes())
}
pub(super) fn imm(a: &mut Asm, x: u32) {
    a.bytes(&[0xb8]);
    a.bytes(&x.to_le_bytes())
}
pub(super) fn cmp(a: &mut Asm, x: u32) {
    a.bytes(&[0x3d]);
    a.bytes(&x.to_le_bytes())
}
fn boolean(a: &mut Asm, cc: u8) {
    a.bytes(&[0x0f, cc, 0xc0, 0x0f, 0xb6, 0xc0, 0x0d]);
    a.bytes(&FALSE.to_le_bytes())
}
pub(super) fn call(a: &mut Asm, label: usize, slot: usize) {
    let delta = (slot * 4) as i32;
    if delta != 0 {
        a.mem(&[0x48, 0x8d], 0x92, delta)
    }
    #[cfg(lumen_arm64)]
    a.region_call(label);
    #[cfg(lumen_x64)]
    {
        a.bytes(&[0xe8]);
        a.rel32(label);
    }
    if delta != 0 {
        a.mem(&[0x48, 0x8d], 0x92, -delta)
    }
}
fn tick(a: &mut Asm, fail: usize) {
    a.bytes(&[0x41, 0xff, 0xca]);
    a.jcc(0x84, fail);
}
fn ret(a: &mut Asm) {
    a.bytes(&[0x41, 0xff, 0xc1, 0xc3])
}
fn truth(a: &mut Asm, yes: usize, no: usize) {
    for x in [FALSE, 0, UNDEF, ZERO, STRING] {
        cmp(a, x);
        a.jcc(0x84, no)
    }
    a.jmp(yes)
}
pub(super) fn record(a: &mut Asm, fail: usize) {
    // 0 < index < next. Every smaller index was fully initialized.
    a.bytes(&[0x85, 0xc0]);
    a.jcc(0x84, fail);
    a.bytes(&[0x44, 0x39, 0xc0]);
    a.jcc(0x83, fail);
}

fn depths(c: &Chunk) -> Option<Vec<Option<usize>>> {
    let mut d = vec![None; c.ops.len()];
    let mut pending = vec![(0, c.n_slots)];
    while let Some((pc, base)) = pending.pop() {
        let here = d.get_mut(pc)?;
        if let Some(old) = *here {
            if old != base {
                return None;
            }
            continue;
        }
        *here = Some(base);
        let (pop, push) = c.jit_stack_effect(pc)?;
        let next = base.checked_sub(pop)?;
        if next < c.n_slots || next + push > FRAME {
            return None;
        }
        let top = next + push;
        match c.ops[pc] {
            Op::Jump(t) => {
                pending.push((t as usize, top));
                continue;
            }
            Op::JumpIfFalse(t) | Op::JumpIfFalsePeek(t) | Op::JumpIfTruePeek(t) => {
                pending.push((t as usize, top))
            }
            Op::Return | Op::ReturnUndef | Op::Throw => continue,
            _ => {}
        }
        pending.push((pc + 1, top));
    }
    Some(d)
}

pub(super) fn compile(g: &mut Graph, extra: &[u32]) -> Option<Vec<u8>> {
    if !g.whole
        && (g.functions[0].as_ref()?.n_params != extra.len() + 1
            || g.functions[1].as_ref()?.n_params != 1)
    {
        return None;
    }
    let mut a = Asm::new();
    let fail = a.label();
    let labels: Vec<_> = g.functions.iter().map(|_| a.label()).collect();
    a.bytes(&[0x41, 0x89, 0xc8, 0x41, 0xb9]);
    a.bytes(&(DEPTH as u32).to_le_bytes());
    a.bytes(&[0x41, 0xba]);
    a.bytes(&8_000_000u32.to_le_bytes());
    a.bytes(&[0x55, 0x89, 0xcd, 0x49, 0x89, 0xe3]);
    if !g.whole {
        call(&mut a, labels[1], 0);
        save(&mut a, 0);
        for (k, &x) in extra.iter().enumerate() {
            put(&mut a, k + 1, x)
        }
    }
    a.bytes(&[0x31, 0xc9]);
    call(&mut a, labels[0], 0);
    a.bytes(&[0x5d]);
    a.bytes(&[0xc3]);
    a.bind(fail);
    a.bytes(&[0x4c, 0x89, 0xdc]);
    imm(&mut a, FAIL);
    a.bytes(&[0x5d, 0xc3]);
    for (k, &label) in labels.iter().enumerate() {
        a.bind(label);
        let Some(c) = g.functions[k].clone() else {
            a.jmp(fail);
            continue;
        };
        let Some(d) = depths(&c) else {
            a.jmp(fail);
            continue;
        };
        tick(&mut a, fail);
        a.bytes(&[0x41, 0xff, 0xc9]);
        a.jcc(0x84, fail);
        if !g.whole && (c.needs_env() || !c.funcs.is_empty()) {
            a.jmp(fail);
            continue;
        }
        if g.parent[k].is_some() || !c.cap_inits.is_empty() || !c.funcs.is_empty() {
            storage::activation(&mut a, &c, fail)
        }
        let initialized = initialized_locals(&c, &d)?;
        for s in c.n_params..c.n_slots {
            if Some(s as u16) != c.arguments_slot && initialized & (1 << s) == 0 {
                put(&mut a, s, UNDEF)
            }
        }
        let pcs: Vec<_> = (0..=c.ops.len()).map(|_| a.label()).collect();
        let mut target = vec![false; c.ops.len()];
        for (j, op) in c.ops.iter().enumerate() {
            if matches!(op, Op::Typeof) && j + 3 < c.ops.len() {
                target[j + 3] = true
            }
            if let Op::Jump(t)
            | Op::JumpIfFalse(t)
            | Op::JumpIfFalsePeek(t)
            | Op::JumpIfTruePeek(t) = *op
            {
                *target.get_mut(t as usize)? = true;
            }
        }
        // In one basic block a guarded global callee can be wired
        // directly to its unique consumer. Never carry facts across joins.
        let mut direct = vec![None; c.ops.len()];
        for (p, op) in c.ops.iter().enumerate() {
            let Some(base) = d[p] else { continue };
            let (n, width) = match *op {
                Op::LoadNameForCall(n, _) => (n, 2),
                Op::LoadName(n, _) => (n, 1),
                _ => continue,
            };
            let name = &c.names[n as usize];
            if g.capture(k, name).is_some() {
                continue;
            }
            let id = g.index(name)?;
            if g.globals[id].pin.is_none() {
                continue;
            }
            for q in p + 1..c.ops.len() {
                if target[q]
                    || matches!(
                        c.ops[q],
                        Op::Return
                            | Op::ReturnUndef
                            | Op::Jump(_)
                            | Op::JumpIfFalse(_)
                            | Op::JumpIfFalsePeek(_)
                            | Op::JumpIfTruePeek(_)
                    )
                {
                    break;
                }
                let Some(top) = d[q] else { break };
                let consumed = top - c.jit_stack_effect(q)?.0;
                if consumed >= base + width {
                    continue;
                }
                if consumed == base
                    && match (width, c.ops[q]) {
                        (2, Op::CallWithThis(..)) => true,
                        (1, Op::New(2, _)) => Some(id) == g.constructor,
                        (1, Op::New(0..=1, _)) => Some(id) == g.array,
                        _ => false,
                    }
                {
                    direct[p] = Some(id);
                    direct[q] = Some(id);
                }
                break;
            }
        }
        // Track only receiver kinds, never field values. A call can mutate
        // the arena but cannot rebind a caller's uncaptured frame locals.
        // Process even instructions consumed by a fusion (notably stores).
        let mut records = 0u64;
        let mut indexed = 0u64;
        let mut skip = 0;
        for (pc, op) in c.ops.iter().enumerate() {
            a.bind(pcs[pc]);
            if target[pc] {
                records = 0;
                indexed = 0;
            }
            if let Op::StoreLocal(s) | Op::UpdateLocal(s, _) = *op {
                let bit = 1u64.checked_shl(s as u32)?;
                records &= !bit;
                indexed &= !bit;
            }
            if pc < skip {
                continue;
            }
            let Some(top) = d[pc] else { continue };
            let (pop, _) = c.jit_stack_effect(pc)?;
            let dst = top - pop;
            let index = |n: u32| g.index(&c.names[n as usize]);
            let source = |pos: usize| (0..pc).rev().find(|&p| d[p] == Some(pos));
            let seq = &c.ops[pc..];
            let clear = |n: usize| !target[pc + 1..pc + n].iter().any(|x| *x);
            // Keep an intermediate in eax while its sole consumer is
            // in this block. A join always sees the canonical frame.
            let finish = |a: &mut Asm, mut next: usize| {
                while next < c.ops.len() && !target[next] {
                    match c.ops[next] {
                        Op::GetProp(n, _) => {
                            let name = &c.names[n as usize];
                            if g.whole && &**name == "length" {
                                break;
                            }
                            let Some(field) = g
                                .fields
                                .as_ref()
                                .and_then(|keys| keys.iter().position(|key| key == name))
                            else {
                                break;
                            };
                            record(a, fail);
                            a.bytes(&[0x8b, 0x44, 0xc7, (4 * field) as u8]);
                        }
                        Op::StrictEq | Op::StrictNotEq if dst > c.n_slots => {
                            if let Some(&Op::JumpIfFalse(t)) = c.ops.get(next + 1) {
                                if !target[next + 1] && t as usize > next + 1 {
                                    a.mem(&[0x3b], 0x82, ((dst - 1) * 4) as i32);
                                    let eq = matches!(c.ops[next], Op::StrictEq);
                                    a.jcc(if eq { 0x85 } else { 0x84 }, pcs[t as usize]);
                                    return next + 2;
                                }
                            }
                            break;
                        }
                        Op::StoreLocal(s) if (s as usize) < c.n_slots => {
                            save(a, s as usize);
                            return next + 1;
                        }
                        Op::Pop => return next + 1,
                        Op::Return => {
                            ret(a);
                            return next + 1;
                        }
                        Op::JumpIfFalse(t) if t as usize > next => {
                            truth(a, pcs[next + 1], pcs[t as usize]);
                            return next + 1;
                        }
                        _ => break,
                    }
                    next += 1;
                }
                save(a, dst);
                next
            };
            // Fuse only a single-entry sequence. Preserve the fuel check on
            // every backwards edge, including a conditional loop latch.
            match seq {
                [Op::Const(n), Op::GetElemLocal(s), ..]
                    if g.whole && clear(2) && (*s as usize) < c.n_slots =>
                {
                    if let Value::Num(v) = c.consts[*n as usize] {
                        // Both the unsigned index and byte displacement
                        // must fit positive signed-byte immediates.
                        if v <= 14.0 && (v as u8 as f64).to_bits() == v.to_bits() {
                            load(&mut a, *s as usize);
                            let bit = 1u64.checked_shl(*s as u32)?;
                            storage::fixed_read(&mut a, v as u8, indexed & bit != 0, fail);
                            indexed |= bit;
                            skip = finish(&mut a, pc + 2);
                            continue;
                        }
                    }
                }
                [Op::LoadLocal(i), Op::GetElemLocal(s), ..]
                    if g.whole
                        && clear(2)
                        && (*s as usize) < c.n_slots
                        && (*i as usize) < c.n_slots =>
                {
                    let bit = 1u64.checked_shl(*s as u32)?;
                    storage::element(
                        &mut a,
                        *s as usize,
                        *i as usize,
                        None,
                        indexed & bit != 0,
                        fail,
                    );
                    indexed |= bit;
                    skip = finish(&mut a, pc + 2);
                    continue;
                }
                [Op::Const(n), op @ (Op::Add | Op::Sub | Op::Ge | Op::Lt), rest @ ..]
                    if clear(2) && top > c.n_slots =>
                {
                    if let Value::Num(v) = c.consts[*n as usize] {
                        if (v as i16 as f64).to_bits() == v.to_bits() {
                            let delta = v as i32;
                            load(&mut a, top - 1);
                            // Range check in biased form. Comparisons and
                            // small increments need no conversion to f64.
                            a.bytes(&[0x2d]);
                            a.bytes(&0x70000000u32.to_le_bytes());
                            cmp(&mut a, 0x20000000);
                            a.jcc(0x87, fail);
                            skip = pc + 2;
                            if matches!(op, Op::Ge | Op::Lt) {
                                cmp(&mut a, 0x10000000u32.wrapping_add(delta as u32));
                                let lt = matches!(op, Op::Lt);
                                if let [Op::JumpIfFalse(t), ..] = rest {
                                    if clear(3) && *t as usize > pc + 2 {
                                        a.jcc(if lt { 0x83 } else { 0x82 }, pcs[*t as usize]);
                                        skip = pc + 3;
                                        continue;
                                    }
                                }
                                boolean(&mut a, if lt { 0x92 } else { 0x93 });
                            } else {
                                let add = if matches!(op, Op::Add) { delta } else { -delta };
                                a.bytes(&[0x05]);
                                a.bytes(&add.to_le_bytes());
                                cmp(&mut a, 0x20000000);
                                a.jcc(0x87, fail);
                                a.bytes(&[0x05]);
                                a.bytes(&0x70000000u32.to_le_bytes());
                            }
                            if let [Op::StoreLocal(s), ..] = rest {
                                if clear(3) && (*s as usize) < c.n_slots {
                                    save(&mut a, *s as usize);
                                    skip = pc + 3;
                                    continue;
                                }
                            }
                            save(&mut a, top - 1);
                            continue;
                        }
                    }
                }
                [Op::LoadLocal(s), Op::LoadName(n, _), Op::InstanceOf(_), tail @ ..]
                    if (*s as usize) < c.n_slots
                        && g.capture(k, &c.names[*n as usize]).is_none()
                        && clear(3) =>
                {
                    let id = index(*n)?;
                    if Some(id) != g.constructor && Some(id) != g.array {
                        a.jmp(fail);
                        continue;
                    }
                    load(&mut a, *s as usize);
                    if Some(id) == g.array {
                        a.bytes(&[0x2d]);
                        a.bytes(&ARRAY.to_le_bytes())
                    }
                    a.bytes(&[0xff, 0xc8]);
                    cmp(&mut a, CAP - 1);
                    match tail {
                        [Op::Not, Op::JumpIfFalse(t), ..] if clear(5) && *t as usize > pc + 4 => {
                            a.jcc(0x82, pcs[*t as usize]);
                            skip = pc + 5
                        }
                        [Op::JumpIfFalse(t), ..] if clear(4) && *t as usize > pc + 3 => {
                            a.jcc(0x83, pcs[*t as usize]);
                            let bit = 1u64.checked_shl(*s as u32)?;
                            if Some(id) == g.constructor {
                                records |= bit;
                            } else {
                                indexed |= bit;
                            }
                            skip = pc + 4
                        }
                        _ => {
                            boolean(&mut a, 0x92);
                            save(&mut a, top);
                            skip = pc + 3
                        }
                    }
                    continue;
                }
                [Op::Const(n), Op::JumpIfFalse(t), ..] if clear(2) && *t as usize > pc + 1 => {
                    if let Value::Bool(b) = c.consts[*n as usize] {
                        if !b {
                            a.jmp(pcs[*t as usize])
                        }
                        skip = pc + 2;
                        continue;
                    }
                }
                [Op::LoadLocal(s), Op::Const(n), eq @ (Op::StrictEq | Op::StrictNotEq), Op::JumpIfFalse(t), ..]
                    if clear(4) && *t as usize > pc + 3 && (*s as usize) < c.n_slots =>
                {
                    let Some(v) = scalar(&c.consts[*n as usize], &mut g.strings) else {
                        a.jmp(fail);
                        continue;
                    };
                    load(&mut a, *s as usize);
                    cmp(&mut a, v);
                    a.jcc(
                        if matches!(eq, Op::StrictEq) {
                            0x85
                        } else {
                            0x84
                        },
                        pcs[*t as usize],
                    );
                    skip = pc + 4;
                    continue;
                }
                [Op::Const(n), eq @ (Op::StrictEq | Op::StrictNotEq), Op::JumpIfFalse(t), ..]
                    if clear(3) && *t as usize > pc + 2 && top > c.n_slots =>
                {
                    let Some(v) = scalar(&c.consts[*n as usize], &mut g.strings) else {
                        a.jmp(fail);
                        continue;
                    };
                    load(&mut a, top - 1);
                    cmp(&mut a, v);
                    a.jcc(
                        if matches!(eq, Op::StrictEq) {
                            0x85
                        } else {
                            0x84
                        },
                        pcs[*t as usize],
                    );
                    skip = pc + 3;
                    continue;
                }
                [Op::LoadLocal(s), Op::Return, ..] if clear(2) && (*s as usize) < c.n_slots => {
                    load(&mut a, *s as usize);
                    ret(&mut a);
                    skip = pc + 2;
                    continue;
                }
                [Op::Const(n), Op::Return, ..] if clear(2) => {
                    let Some(v) = scalar(&c.consts[*n as usize], &mut g.strings) else {
                        a.jmp(fail);
                        continue;
                    };
                    imm(&mut a, v);
                    ret(&mut a);
                    skip = pc + 2;
                    continue;
                }
                [Op::LoadLocal(s), Op::StoreLocal(t), ..]
                    if clear(2) && (*s as usize) < c.n_slots && (*t as usize) < c.n_slots =>
                {
                    load(&mut a, *s as usize);
                    save(&mut a, *t as usize);
                    skip = pc + 2;
                    continue;
                }
                [Op::Const(n), Op::StoreLocal(t), ..] if clear(2) && (*t as usize) < c.n_slots => {
                    let Some(v) = scalar(&c.consts[*n as usize], &mut g.strings) else {
                        a.jmp(fail);
                        continue;
                    };
                    put(&mut a, *t as usize, v);
                    skip = pc + 2;
                    continue;
                }
                _ => {}
            }
            match *op {
                Op::Const(n) => {
                    let Some(v) = scalar(&c.consts[n as usize], &mut g.strings) else {
                        a.jmp(fail);
                        continue;
                    };
                    put(&mut a, dst, v);
                }
                Op::Undef => put(&mut a, dst, UNDEF),
                Op::Pop => {}
                Op::Dup => {
                    load(&mut a, dst);
                    save(&mut a, dst + 1)
                }
                Op::LoadLocal(s) if (s as usize) < c.n_slots => {
                    load(&mut a, s as usize);
                    skip = finish(&mut a, pc + 1)
                }
                Op::StoreLocal(s) if (s as usize) < c.n_slots => {
                    load(&mut a, dst);
                    save(&mut a, s as usize)
                }
                Op::LoadName(n, _) | Op::LoadNameForCall(n, _) => {
                    if direct[pc].is_some() {
                        continue;
                    }
                    let method = matches!(op, Op::LoadNameForCall(..));
                    if method {
                        put(&mut a, dst, UNDEF)
                    }
                    let slot = dst + usize::from(method);
                    if let Some((depth, offset)) = g.capture(k, &c.names[n as usize]) {
                        storage::binding(&mut a, depth, offset, None);
                        save(&mut a, slot);
                        continue;
                    }
                    let id = index(n)?;
                    if g.globals[id].pin.is_some() {
                        put(&mut a, slot, FUNCTION + id as u32)
                    } else {
                        a.mem(&[0x8b], 0x86, (4 * id) as i32);
                        save(&mut a, slot)
                    }
                }
                Op::LoadCap(n) | Op::StoreCap(n) if g.whole => {
                    let (depth, slot) = g.capture(k, &c.names[n as usize])?;
                    let store = matches!(op, Op::StoreCap(_));
                    storage::binding(&mut a, depth, slot, store.then_some(dst));
                    if !store {
                        skip = finish(&mut a, pc + 1)
                    }
                }
                Op::MakeClosure(n, _) if g.whole => {
                    storage::closure(&mut a, g.nested[&(k, n)], fail);
                    skip = finish(&mut a, pc + 1)
                }
                Op::MakeArray(n) if g.whole => {
                    storage::literal(&mut a, dst, n as usize, ARRAY, fail);
                    skip = finish(&mut a, pc + 1)
                }
                Op::New(argc @ 0..=1, _) if g.whole => {
                    let Some(id) = g.array else {
                        a.jmp(fail);
                        continue;
                    };
                    if direct[pc] != Some(id) {
                        load(&mut a, dst);
                        cmp(&mut a, FUNCTION + id as u32);
                        a.jcc(0x85, fail);
                    }
                    storage::new_array(&mut a, (argc == 1).then_some(dst + 1), fail);
                    skip = finish(&mut a, pc + 1)
                }
                Op::GetMethod(n, _) if g.whole && &*c.names[n as usize] == "push" => {
                    put(&mut a, dst + 1, PUSH)
                }
                Op::GetElem
                | Op::GetElemLocal(_)
                | Op::SetElemLocal(_)
                | Op::SetElemLocalDrop(_)
                | Op::SetElemDrop
                | Op::SetElem
                    if g.whole =>
                {
                    let (base, pos) = match *op {
                        Op::GetElemLocal(s) | Op::SetElemLocal(s) | Op::SetElemLocalDrop(s) => {
                            (s as usize, dst)
                        }
                        _ => (dst, dst + 1),
                    };
                    if base >= FRAME {
                        return None;
                    }
                    let store = !matches!(op, Op::GetElem | Op::GetElemLocal(_));
                    storage::element(&mut a, base, pos, store.then_some(pos + 1), false, fail);
                    if !matches!(op, Op::SetElemLocalDrop(_) | Op::SetElemDrop) {
                        skip = finish(&mut a, pc + 1)
                    }
                }
                Op::SetPropLocalDrop(_, n, _) | Op::SetPropDrop(n, _) if g.whole => {
                    let Some(field) = g
                        .fields
                        .as_ref()?
                        .iter()
                        .position(|key| key == &c.names[n as usize])
                    else {
                        a.jmp(fail);
                        continue;
                    };
                    let (obj, src) = if let Op::SetPropLocalDrop(s, ..) = *op {
                        (s as usize, dst)
                    } else {
                        (dst, dst + 1)
                    };
                    if obj >= FRAME {
                        return None;
                    }
                    load(&mut a, obj);
                    record(&mut a, fail);
                    a.bytes(&[0x39, 0xe8]);
                    a.jcc(0x82, fail);
                    a.mem(&[0x8b], 0x8a, (src * 4) as i32);
                    a.bytes(&[0x89, 0x4c, 0xc7, (4 * field) as u8]);
                }
                Op::StoreNameCached(n, _) => {
                    load(&mut a, dst);
                    a.mem(&[0x89], 0x86, (4 * index(n)?) as i32)
                }
                Op::UpdateNameCached(n, _, UpdKind::IncDiscard) => {
                    let off = (4 * index(n)?) as i32;
                    a.mem(&[0x8b], 0x86, off);
                    cmp(&mut a, 0x70000000);
                    a.jcc(0x82, fail);
                    cmp(&mut a, 0x90000000);
                    a.jcc(0x83, fail);
                    a.bytes(&[0xff, 0xc0]);
                    a.mem(&[0x89], 0x86, off)
                }
                Op::Typeof if matches!(c.ops.get(pc+1..pc+3),Some([Op::Const(n),Op::StrictEq]) if matches!(&c.consts[*n as usize],Value::Str(s) if s.as_str()=="number")) =>
                {
                    // Produce the actual typeof string for numeric operands.
                    // Other types cannot match the following "number" test.
                    if d.get(pc + 3) != Some(&Some(top)) {
                        return None;
                    }
                    load(&mut a, dst);
                    a.bytes(&[0x2d]);
                    a.bytes(&0x70000000u32.to_le_bytes());
                    cmp(&mut a, 0x20000000);
                    boolean(&mut a, 0x96);
                    save(&mut a, dst);
                    a.jmp(pcs[pc + 3])
                }
                Op::GetProp(n, _) | Op::GetPropLocal(_, n, _) => {
                    if let Op::GetPropLocal(s, ..) = *op {
                        if s as usize >= c.n_slots {
                            return None;
                        }
                        load(&mut a, s as usize)
                    } else {
                        load(&mut a, dst)
                    }
                    if g.whole && &*c.names[n as usize] == "length" {
                        storage::array_base(&mut a, true, fail);
                        a.bytes(&[0x8b, 0x04, 0xc7, 0x0d]);
                        a.bytes(&ZERO.to_le_bytes());
                        skip = finish(&mut a, pc + 1);
                        continue;
                    }
                    let Some(field) = g
                        .fields
                        .as_ref()?
                        .iter()
                        .position(|key| key == &c.names[n as usize])
                    else {
                        a.jmp(fail);
                        continue;
                    };
                    let bit = match *op {
                        Op::GetPropLocal(s, ..) => 1u64.checked_shl(s as u32)?,
                        _ => 0,
                    };
                    if records & bit == 0 {
                        record(&mut a, fail);
                        records |= bit;
                    }
                    a.bytes(&[0x8b, 0x44, 0xc7, (4 * field) as u8]);
                    skip = finish(&mut a, pc + 1);
                }
                Op::GetElemLocal(s) if (s as usize) < c.n_slots => {
                    load(&mut a, dst);
                    a.bytes(&[0x2d]);
                    a.bytes(&ZERO.to_le_bytes());
                    cmp(&mut a, 1);
                    a.jcc(0x87, fail);
                    a.bytes(&[0x89, 0xc1]);
                    load(&mut a, s as usize);
                    a.bytes(&[0x2d]);
                    a.bytes(&ARRAY.to_le_bytes());
                    record(&mut a, fail);
                    a.bytes(&[0x48, 0x8d, 0x04, 0xc7, 0x8b, 0x04, 0x88]);
                    skip = finish(&mut a, pc + 1)
                }
                Op::New(2, _) => {
                    if direct[pc] != g.constructor {
                        load(&mut a, dst);
                        cmp(&mut a, FUNCTION + g.constructor? as u32);
                        a.jcc(0x85, fail);
                    }
                    allocate(&mut a, dst + 1, fail);
                    skip = finish(&mut a, pc + 1)
                }
                Op::InstanceOf(_) => {
                    let Some(Op::LoadName(n, _)) = pc.checked_sub(1).and_then(|p| c.ops.get(p))
                    else {
                        a.jmp(fail);
                        continue;
                    };
                    let id = index(*n)?;
                    if direct[pc] != Some(id) {
                        load(&mut a, dst + 1);
                        cmp(&mut a, FUNCTION + id as u32);
                        a.jcc(0x85, fail);
                    }
                    load(&mut a, dst);
                    if Some(id) == g.array {
                        a.bytes(&[0x2d]);
                        a.bytes(&ARRAY.to_le_bytes())
                    } else if Some(id) != g.constructor {
                        a.jmp(fail);
                        continue;
                    }
                    a.bytes(&[0xff, 0xc8]);
                    cmp(&mut a, CAP - 1);
                    boolean(&mut a, 0x92);
                    skip = finish(&mut a, pc + 1)
                }
                Op::UpdateLocal(s, kind @ (UpdKind::IncDiscard | UpdKind::DecDiscard))
                    if (s as usize) < c.n_slots =>
                {
                    load(&mut a, s as usize);
                    let inc = matches!(kind, UpdKind::IncDiscard);
                    a.bytes(&[0x2d]);
                    a.bytes(&(if inc { 0x70000000u32 } else { 0x70000001 }).to_le_bytes());
                    cmp(&mut a, 0x20000000);
                    a.jcc(0x83, fail);
                    a.bytes(&[0x05]);
                    a.bytes(&(if inc { 0x70000001u32 } else { 0x70000000 }).to_le_bytes());
                    save(&mut a, s as usize)
                }
                Op::Neg => {
                    load(&mut a, dst);
                    integer(&mut a, fail);
                    a.bytes(&[0xf7, 0xd8]);
                    a.jcc(0x84, fail);
                    bounded(&mut a, fail);
                    skip = finish(&mut a, pc + 1)
                }
                Op::Add | Op::Sub | Op::Ge | Op::Lt => {
                    load(&mut a, dst);
                    integer(&mut a, fail);
                    a.bytes(&[0x89, 0xc1]);
                    load(&mut a, dst + 1);
                    integer(&mut a, fail);
                    match *op {
                        Op::Add => {
                            a.bytes(&[0x01, 0xc8]);
                            bounded(&mut a, fail)
                        }
                        Op::Sub => {
                            a.bytes(&[0x29, 0xc1, 0x89, 0xc8]);
                            bounded(&mut a, fail)
                        }
                        _ => {
                            a.bytes(&[0x39, 0xc1]);
                            boolean(&mut a, if matches!(op, Op::Ge) { 0x9d } else { 0x9c })
                        }
                    }
                    skip = finish(&mut a, pc + 1)
                }
                Op::StrictEq | Op::StrictNotEq => {
                    load(&mut a, dst);
                    a.mem(&[0x3b], 0x82, ((dst + 1) * 4) as i32);
                    if let [_, Op::JumpIfFalse(t), ..] = seq {
                        if clear(2) && *t as usize > pc + 1 {
                            a.jcc(
                                if matches!(op, Op::StrictEq) {
                                    0x85
                                } else {
                                    0x84
                                },
                                pcs[*t as usize],
                            );
                            skip = pc + 2;
                            continue;
                        }
                    }
                    boolean(
                        &mut a,
                        if matches!(op, Op::StrictEq) {
                            0x94
                        } else {
                            0x95
                        },
                    );
                    skip = finish(&mut a, pc + 1)
                }
                Op::Call(n, _) if g.whole => {
                    storage::invoke(&mut a, g, &labels, k, dst, n as usize, fail);
                    skip = finish(&mut a, pc + 1);
                }
                Op::CallWithThis(n, _) => {
                    if n == 1
                        && g.whole
                        && matches!(source(dst + 1).map(|p| c.ops[p]), Some(Op::GetMethod(..)))
                    {
                        storage::push(&mut a, dst, fail);
                        skip = finish(&mut a, pc + 1);
                        continue;
                    }
                    let Some(Op::LoadNameForCall(name, _)) = source(dst).map(|p| &c.ops[p]) else {
                        a.jmp(fail);
                        continue;
                    };
                    if g.whole && g.capture(k, &c.names[*name as usize]).is_some() {
                        storage::invoke(&mut a, g, &labels, k, dst + 1, n as usize, fail);
                        skip = finish(&mut a, pc + 1);
                        continue;
                    }
                    let id = index(*name)?;
                    let Some(callee) = g.functions[id].as_ref() else {
                        a.jmp(fail);
                        continue;
                    };
                    if let Some(slot) = callee.arguments_slot {
                        if !g.whole
                            || callee.n_params != 0
                            || slot as usize >= callee.n_slots
                            || dst + 2 + slot as usize >= FRAME
                        {
                            a.jmp(fail);
                            continue;
                        }
                        if let Some(plan) = unroll::Plan::build(g, callee, n as usize) {
                            if direct[pc] != Some(id) {
                                load(&mut a, dst + 1);
                                cmp(&mut a, FUNCTION + id as u32);
                                a.jcc(0x85, fail);
                            }
                            plan.emit(&mut a, dst + 2, fail);
                            skip = finish(&mut a, pc + 1);
                            continue;
                        }
                        storage::literal(&mut a, dst + 2, n as usize, ARGUMENTS, fail);
                        save(&mut a, dst + 2 + slot as usize);
                    } else if callee.n_params != n as usize {
                        a.jmp(fail);
                        continue;
                    }
                    if direct[pc] != Some(id) {
                        load(&mut a, dst + 1);
                        cmp(&mut a, FUNCTION + id as u32);
                        a.jcc(0x85, fail);
                    }
                    if !leaf(&mut a, g, callee, dst + 2, fail) {
                        if !callee.cap_inits.is_empty() || !callee.funcs.is_empty() {
                            a.bytes(&[0x31, 0xc9])
                        }
                        call(&mut a, labels[id], dst + 2);
                    }
                    skip = finish(&mut a, pc + 1);
                }
                Op::Jump(t) => {
                    if t as usize <= pc {
                        tick(&mut a, fail)
                    }
                    a.jmp(pcs[t as usize])
                }
                Op::JumpIfFalse(t) | Op::JumpIfFalsePeek(t) | Op::JumpIfTruePeek(t) => {
                    if t as usize <= pc {
                        tick(&mut a, fail)
                    }
                    load(&mut a, dst);
                    let (mut yes, mut no) = (pcs[pc + 1], pcs[t as usize]);
                    if matches!(op, Op::JumpIfTruePeek(_)) {
                        std::mem::swap(&mut yes, &mut no)
                    }
                    truth(&mut a, yes, no);
                }
                Op::Not => {
                    let yes = a.label();
                    let no = a.label();
                    load(&mut a, dst);
                    truth(&mut a, yes, no);
                    a.bind(yes);
                    put(&mut a, dst, FALSE);
                    a.jmp(pcs[pc + 1]);
                    a.bind(no);
                    put(&mut a, dst, TRUE)
                }
                Op::Return => {
                    load(&mut a, dst);
                    ret(&mut a)
                }
                Op::ReturnUndef => {
                    imm(&mut a, UNDEF);
                    ret(&mut a)
                }
                _ => a.jmp(fail),
            }
        }
        a.bind(pcs[c.ops.len()]);
        a.jmp(fail);
    }
    #[cfg(lumen_x64)]
    return Some(a.finish(&mut [], &mut []));
    #[cfg(lumen_arm64)]
    a.finish()
}

fn integer(a: &mut Asm, fail: usize) {
    a.bytes(&[0x2d]);
    a.bytes(&0x70000000u32.to_le_bytes());
    cmp(a, 0x20000000);
    a.jcc(0x87, fail);
    a.bytes(&[0x2d]);
    a.bytes(&0x10000000u32.to_le_bytes())
}
fn bounded(a: &mut Asm, fail: usize) {
    a.bytes(&[0x05]);
    a.bytes(&0x10000000u32.to_le_bytes());
    cmp(a, 0x20000000);
    a.jcc(0x87, fail);
    a.bytes(&[0x05]);
    a.bytes(&0x70000000u32.to_le_bytes())
}

// A local need not be cleared at entry if every possible first read
// is dominated by a store. Meet at joins is intersection.
fn initialized_locals(c: &Chunk, d: &[Option<usize>]) -> Option<u64> {
    let mut assigned = vec![u64::MAX; c.ops.len()];
    let mut pending = vec![(0, 0u64)];
    let mut needs = 0u64;
    while let Some((pc, incoming)) = pending.pop() {
        let state = assigned.get_mut(pc)?;
        if *state & incoming == *state {
            continue;
        }
        *state &= incoming;
        let mut out = *state;
        match c.ops[pc] {
            Op::StoreLocal(s) => out |= 1u64.checked_shl(s as u32)?,
            Op::LoadLocal(s)
            | Op::UpdateLocal(s, _)
            | Op::GetPropLocal(s, ..)
            | Op::SetPropLocalDrop(s, ..)
            | Op::GetElemLocal(s)
            | Op::SetElemLocal(s)
            | Op::SetElemLocalDrop(s) => {
                needs |= 1u64.checked_shl(s as u32)? & !out;
            }
            Op::Jump(t) => {
                pending.push((t as usize, out));
                continue;
            }
            Op::JumpIfFalse(t) | Op::JumpIfFalsePeek(t) | Op::JumpIfTruePeek(t) => {
                pending.push((t as usize, out))
            }
            Op::Return | Op::ReturnUndef | Op::Throw => continue,
            _ => {}
        }
        if d.get(pc + 1)?.is_some() {
            pending.push((pc + 1, out))
        }
    }
    Some(!needs)
}

fn allocate(a: &mut Asm, args: usize, fail: usize) {
    a.bytes(&[0x41, 0x81, 0xf8]);
    a.bytes(&CAP.to_le_bytes());
    a.jcc(0x83, fail);
    // Keep loads the same width as the stores to the argument slots.
    load(a, args);
    a.mem(&[0x8b], 0x8a, ((args + 1) * 4) as i32);
    a.bytes(&[
        0x42, 0x89, 0x04, 0xc7, 0x42, 0x89, 0x4c, 0xc7, 4, 0x44, 0x89, 0xc0, 0x41, 0xff, 0xc0,
    ]);
}

fn leaf(a: &mut Asm, g: &Graph, c: &Chunk, start: usize, fail: usize) -> bool {
    if c.needs_env() {
        return false;
    }
    let id = |n: u32| g.index(&c.names[n as usize]);
    match c.ops.as_slice() {
        [Op::LoadName(n, _), Op::LoadLocal(0), Op::LoadLocal(1), Op::New(2, _), Op::Return, Op::ReturnUndef]
            if c.n_params == 2 && id(*n) == g.constructor =>
        {
            allocate(a, start, fail)
        }
        [Op::LoadLocal(0), Op::Typeof, Op::Const(n), Op::StrictEq, Op::Return, Op::ReturnUndef]
            if c.n_params == 1
                && matches!(&c.consts[*n as usize],Value::Str(s) if s.as_str()=="number") =>
        {
            load(a, start);
            a.bytes(&[0x2d]);
            a.bytes(&0x70000000u32.to_le_bytes());
            cmp(a, 0x20000000);
            boolean(a, 0x96);
        }
        [Op::LoadLocal(0), Op::LoadName(n, _), Op::InstanceOf(_), Op::Return, Op::ReturnUndef]
            if c.n_params == 1
                && id(*n).is_some()
                && (id(*n) == g.constructor || id(*n) == g.array) =>
        {
            load(a, start);
            if id(*n) == g.array {
                a.bytes(&[0x2d]);
                a.bytes(&ARRAY.to_le_bytes())
            }
            a.bytes(&[0xff, 0xc8]);
            cmp(a, CAP - 1);
            boolean(a, 0x92)
        }
        _ => return false,
    }
    true
}

#[cfg(all(test, lumen_arm64))]
#[test]
fn allocation_guard_after_region_call_uses_comparison_flags() {
    fn emit(after_call: bool) -> Vec<u8> {
        let mut a = Asm::new();
        let fail = a.label();
        if after_call {
            let callee = a.label();
            a.bind(callee);
            call(&mut a, callee, 2);
        }
        allocate(&mut a, 0, fail);
        a.bind(fail);
        a.finish().unwrap()
    }

    // Both guards branch the same distance. A preceding recursive call
    // must not turn the arena limit check into a test of the graph miss bit.
    let standalone = emit(false);
    let after_call = emit(true);
    let prologue = Asm::new().finish().unwrap().len();
    assert!(after_call.ends_with(&standalone[prologue..]));
}
