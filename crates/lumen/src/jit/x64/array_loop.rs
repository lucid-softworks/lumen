//! Lower a straight-line counted loop to affine streams. The first iteration
//! executes normally. On a back edge, validate the entire remaining range
//! before the first write. Loads and stores stay in source order, so different
//! parameters may refer to the same array, including overlapping ranges.
use super::{Asm, Op, Source, UpdKind};
use crate::{
    jit::JitCtx,
    value::{Exotic, JitLayout, Value},
};
use std::{mem::ManuallyDrop, rc::Rc};

enum Bound {
    Constant(f64),
    Local(u16),
    Name(u32),
    Length(u16),
}

#[derive(Clone, Copy)]
struct Index {
    slot: u16,
    delta: i32,
}

struct Stream {
    array: u16,
    index: Index,
    write: bool,
}

pub(in crate::jit) struct Guards {
    bound: Bound,
    inclusive: bool,
    counter: u16,
    increments: Vec<u16>,
    scalars: Vec<u16>,
    streams: Vec<Stream>,
}

enum Inst {
    Load(u8, u16),
    Constant(u8, u64),
    Binary(u8, u8),
    Read(u8, usize),
    Write(u8, usize),
    Save(u8, u16),
}

#[derive(Clone, Copy)]
enum Operand {
    Index(Index),
    Num(u8),
}

struct Plan {
    guards: Guards,
    code: Vec<Inst>,
    peak: u8,
}

impl Plan {
    fn build(source: &Source<'_>, head: usize, jump: usize) -> Option<Self> {
        let ops = source.jit_ops();
        let [Op::LoadLocal(counter), bound, cmp, Op::JumpIfFalse(exit), body @ ..] =
            ops.get(head..jump)?
        else {
            return None;
        };
        if *exit as usize != jump + 1 || !matches!(cmp, Op::Lt | Op::Le) || body.len() > 96 {
            return None;
        }
        if !body.iter().any(|op| {
            matches!(
                op,
                Op::GetElemLocal(_) | Op::SetElemLocalDrop(_) | Op::SetElemLocal(_)
            )
        }) {
            return None;
        }
        let bound = match *bound {
            Op::LoadLocal(s) => Bound::Local(s),
            Op::Const(k) => Bound::Constant(f64::from_bits(source.jit_const_num(k)?)),
            Op::LoadName(_, c) => Bound::Name(c),
            Op::GetPropLocal(s, ..) if source.site(head + 1).length => Bound::Length(s),
            _ => return None,
        };
        let mut increments = Vec::new();
        for op in body {
            if let Op::UpdateLocal(s, UpdKind::IncDiscard | UpdKind::PreInc | UpdKind::PostInc) = op
            {
                if increments.contains(s) {
                    return None;
                }
                increments.push(*s);
            }
        }
        if !increments.contains(counter) {
            return None;
        }
        let mut guards = Guards {
            bound,
            inclusive: matches!(cmp, Op::Le),
            counter: *counter,
            increments,
            scalars: vec![],
            streams: vec![],
        };
        let mut advanced = Vec::new();
        let mut code = Vec::new();
        let mut stack = Vec::new();
        let mut depth = 0;
        let mut peak = 0;
        let mut assigned = Vec::new();
        for op in body {
            match *op {
                Op::LoadLocal(s) if guards.increments.contains(&s) => {
                    stack.push(Operand::Index(Index {
                        slot: s,
                        delta: i32::from(advanced.contains(&s)),
                    }));
                }
                Op::UpdateLocal(
                    s,
                    kind @ (UpdKind::IncDiscard | UpdKind::PreInc | UpdKind::PostInc),
                ) => {
                    advanced.push(s);
                    if !matches!(kind, UpdKind::IncDiscard) {
                        stack.push(Operand::Index(Index {
                            slot: s,
                            delta: i32::from(matches!(kind, UpdKind::PreInc)),
                        }));
                    }
                }
                Op::ToPropKeyLocal(_) if matches!(stack.last(), Some(Operand::Index(_))) => {}
                Op::Dup if matches!(stack.last(), Some(Operand::Index(_))) => {
                    stack.push(*stack.last()?)
                }
                Op::LoadLocal(s) => {
                    if !guards.scalars.contains(&s) {
                        guards.scalars.push(s);
                    }
                    code.push(Inst::Load(depth, s));
                    stack.push(Operand::Num(depth));
                    depth += 1;
                }
                Op::Const(k) => {
                    code.push(Inst::Constant(depth, source.jit_const_num(k)?));
                    stack.push(Operand::Num(depth));
                    depth += 1;
                }
                Op::Add | Op::Sub | Op::Mul | Op::Div => {
                    let Operand::Num(rhs) = stack.pop()? else {
                        return None;
                    };
                    let opcode = match op {
                        Op::Add => 0x58,
                        Op::Sub => 0x5c,
                        Op::Mul => 0x59,
                        _ => 0x5e,
                    };
                    match stack.last_mut()? {
                        Operand::Num(lhs) => code.push(Inst::Binary(*lhs, opcode)),
                        Operand::Index(index) if matches!(op, Op::Add | Op::Sub) => {
                            let Inst::Constant(reg, bits) = code.pop()? else {
                                return None;
                            };
                            let n = f64::from_bits(bits);
                            if reg != rhs || (n as i16) as f64 != n {
                                return None;
                            }
                            index.delta += if matches!(op, Op::Add) {
                                n as i32
                            } else {
                                -(n as i32)
                            };
                        }
                        _ => return None,
                    }
                    depth -= 1;
                }
                Op::GetElemLocal(array) => {
                    let Operand::Index(index) = stack.pop()? else {
                        return None;
                    };
                    code.push(Inst::Read(depth, guards.streams.len()));
                    guards.streams.push(Stream {
                        array,
                        index,
                        write: false,
                    });
                    stack.push(Operand::Num(depth));
                    depth += 1;
                }
                Op::SetElemLocal(array) | Op::SetElemLocalDrop(array) => {
                    let Operand::Num(src) = stack.pop()? else {
                        return None;
                    };
                    let Operand::Index(index) = stack.pop()? else {
                        return None;
                    };
                    code.push(Inst::Write(src, guards.streams.len()));
                    guards.streams.push(Stream {
                        array,
                        index,
                        write: true,
                    });
                    if matches!(op, Op::SetElemLocal(_)) {
                        stack.push(Operand::Num(src));
                    } else {
                        depth -= 1;
                    }
                }
                Op::StoreLocal(s) => {
                    let Operand::Num(src) = stack.pop()? else {
                        return None;
                    };
                    if guards.increments.contains(&s) {
                        return None;
                    }
                    if !guards.scalars.contains(&s) {
                        guards.scalars.push(s);
                    }
                    assigned.push(s);
                    code.push(Inst::Save(src, s));
                    depth -= 1;
                }
                _ => return None,
            }
            peak = peak.max(depth);
        }
        if let Bound::Local(s) = guards.bound {
            if assigned.contains(&s) || guards.increments.contains(&s) {
                return None;
            }
        }
        if !stack.is_empty() || peak > 6 || guards.streams.len() > 16 {
            return None;
        }
        Some(Self { guards, code, peak })
    }
}

type View = [*mut u8; 3];

fn natural(n: f64) -> Option<usize> {
    let v = n as u32;
    (n == f64::from(v)).then_some(v as usize)
}

// The frame owns all receivers. No user code, allocation of JS objects,
// collection or fallback is possible between successful preparation and exit.
unsafe extern "C" fn prepare(ctx: *const JitCtx, guards: *const Guards, views: *mut View) -> usize {
    let ctx = &*ctx;
    let g = &*guards;
    let slots = std::slice::from_raw_parts(ctx.slots, ctx.n_slots);
    let number = |s: u16| match slots[s as usize] {
        Value::Num(n) => Some(n),
        _ => None,
    };
    let run = || -> Option<usize> {
        let limit = match g.bound {
            Bound::Constant(n) => n,
            Bound::Local(s) => number(s)?,
            Bound::Name(cache) => {
                if ctx.env_raw.is_null() {
                    return None;
                }
                let env = ManuallyDrop::new(Rc::from_raw(ctx.env_raw.cast()));
                let Value::Num(n) = (*ctx.chunk).name_ic_hit(&*ctx.interp, &env, cache)? else {
                    return None;
                };
                n
            }
            Bound::Length(s) => {
                let Value::Obj(o) = &slots[s as usize] else {
                    return None;
                };
                let obj = o.try_borrow().ok()?;
                if !obj.ic_plain.get() || !matches!(obj.exotic, Exotic::Array) {
                    return None;
                }
                let p = obj.props.length_property()?;
                if p.accessor() {
                    return None;
                }
                let Value::Num(n) = p.value() else {
                    return None;
                };
                n
            }
        };
        let count = (natural(limit)? + usize::from(g.inclusive))
            .checked_sub(natural(number(g.counter)?)?)?;
        if count < 2 {
            return None;
        }
        for &s in &g.increments {
            natural(number(s)?)?;
        }
        for &s in &g.scalars {
            number(s)?;
        }
        for (i, stream) in g.streams.iter().enumerate() {
            let Value::Obj(o) = &slots[stream.array as usize] else {
                return None;
            };
            let start = natural(number(stream.index.slot)? + f64::from(stream.index.delta))?;
            let mut obj = o.try_borrow_mut().ok()?;
            if !obj.ic_plain.get() || !matches!(obj.exotic, Exotic::Array) {
                return None;
            }
            let view = obj
                .props
                .jit_numeric_range(start, start + count, stream.write)?;
            views.add(i).write(view);
        }
        #[cfg(test)]
        TRIPS.set(TRIPS.get() + count);
        Some(count)
    };
    run().unwrap_or(0)
}

fn load(a: &mut Asm, dst: u8, s: u16) {
    a.bytes(&[0xf2, 0x41, 0x0f, 0x10, 0x87 | dst << 3]);
    a.bytes(&(i32::from(s) * 16 + 8).to_le_bytes());
}
fn store(a: &mut Asm, src: u8, s: u16) {
    a.bytes(&[0xf2, 0x41, 0x0f, 0x11, 0x87 | src << 3]);
    a.bytes(&(i32::from(s) * 16 + 8).to_le_bytes());
}

pub(super) fn emit(
    a: &mut Asm,
    source: &Source<'_>,
    layout: &JitLayout,
    pcs: &[usize],
    head: usize,
    jump: usize,
    pins: &mut Vec<Box<Guards>>,
) -> bool {
    if head >= jump
        || jump + 1 >= pcs.len()
        || !layout.valid
        || layout.entry_accessor != layout.entry_value + 8
    {
        return false;
    }
    let Some(Plan { guards, code, peak }) = Plan::build(source, head, jump) else {
        return false;
    };
    let shadow = if cfg!(windows) { 32 } else { 0 };
    let size =
        (shadow + std::mem::size_of::<View>() * guards.streams.len()).next_multiple_of(16) as u32;
    let guard = Box::new(guards);
    let miss = a.label();
    let repeat = a.label();
    a.bytes(&[0x48, 0x81, 0xec]);
    a.bytes(&size.to_le_bytes());
    #[cfg(not(windows))]
    a.bytes(&[0x4c, 0x89, 0xe7, 0x48, 0x89, 0xe2, 0x48, 0xbe]); // ctx, guards, rsp
    #[cfg(windows)]
    a.bytes(&[0x4c, 0x89, 0xe1, 0x4c, 0x8d, 0x44, 0x24, 32, 0x48, 0xba]);
    a.bytes(&(&*guard as *const Guards as usize).to_le_bytes());
    a.bytes(&[0x48, 0xb8]);
    a.bytes(&(prepare as *const () as usize).to_le_bytes());
    a.bytes(&[0xff, 0xd0, 0x48, 0x85, 0xc0]);
    a.jcc(0x84, miss);
    a.bytes(&[0x49, 0x89, 0xc0, 0x45, 0x31, 0xc9]); // r8=count, r9=iteration

    // Keep frequently used locals in the volatile XMM registers above the expression stack.
    let homes = &guard.scalars[..guard.scalars.len().min((6 - peak) as usize)];
    let home = |slot| {
        homes
            .iter()
            .position(|&s| s == slot)
            .map(|i| peak + i as u8)
    };
    for &s in homes {
        load(a, home(s).unwrap(), s);
    }
    let view = |i: usize, word: usize| {
        ((shadow + i * std::mem::size_of::<View>() + word * 8) as u32).to_le_bytes()
    };
    a.bind(repeat);
    for inst in &code {
        match *inst {
            Inst::Constant(dst, bits) => super::numeric_loop::constant(a, dst, bits),
            Inst::Load(dst, s) => {
                if let Some(src) = home(s) {
                    a.bytes(&[0x66, 0x0f, 0x28, 0xc0 | dst << 3 | src]);
                } else {
                    load(a, dst, s);
                }
            }
            Inst::Save(src, s) => {
                if let Some(dst) = home(s) {
                    a.bytes(&[0x66, 0x0f, 0x28, 0xc0 | dst << 3 | src]);
                } else {
                    store(a, src, s);
                }
            }
            Inst::Binary(dst, op) => a.bytes(&[0xf2, 0x0f, op, 0xc0 | dst << 3 | (dst + 1)]),
            Inst::Read(dst, i) => {
                a.bytes(&[0x48, 0x8b, 0x84, 0x24]);
                a.bytes(&view(i, 0));
                a.bytes(&[0xf2, 0x42, 0x0f, 0x10, 0x04 | dst << 3, 0xc8]); // mirror[r9]
            }
            Inst::Write(src, i) => {
                // Canonicalize NaNs on the packed heap boundary without
                // changing the assignment expression's original register.
                a.bytes(&[0x66, 0x48, 0x0f, 0x7e, 0xc2 | src << 3]); // movq rdx,xmm
                a.bytes(&[0x66, 0x0f, 0x2e, 0xc0 | src << 3 | src]);
                let ordered = a.label();
                a.jcc(0x8b, ordered);
                a.bytes(&[0x48, 0xba]);
                a.bytes(&crate::value::PACK_CANON_NAN.to_le_bytes());
                a.bind(ordered);
                a.bytes(&[0x48, 0x8b, 0x84, 0x24]);
                a.bytes(&view(i, 0));
                a.bytes(&[0x4a, 0x89, 0x14, 0xc8]); // mirror[r9]=rdx
                a.bytes(&[0x48, 0x8b, 0x84, 0x24]);
                a.bytes(&view(i, 1));
                a.bytes(&[0x42, 0x8b, 0x04, 0x88]); // eax=slots[r9]
                a.bytes(&[0x48, 0x69, 0xc0]);
                a.bytes(&(layout.entry_size as u32).to_le_bytes());
                a.bytes(&[0x48, 0x03, 0x84, 0x24]);
                a.bytes(&view(i, 2));
                a.bytes(&[0x48, 0x89, 0x90]);
                a.bytes(&(layout.entry_value as u32).to_le_bytes());
            }
        }
    }
    a.bytes(&[0x49, 0xff, 0xc1, 0x4d, 0x39, 0xc1]);
    a.jcc(0x82, repeat);
    for &s in homes {
        if code
            .iter()
            .any(|inst| matches!(inst, Inst::Save(_, slot) if *slot == s))
        {
            store(a, home(s).unwrap(), s);
        }
    }
    // Both the starting indices and count are bounded by uint32 range,
    // so adding the trip count is exact even when the final index exceeds it.
    a.bytes(&[0xf2, 0x49, 0x0f, 0x2a, 0xc8]); // cvtsi2sd xmm1,r8
    for &s in &guard.increments {
        load(a, 0, s);
        a.bytes(&[0xf2, 0x0f, 0x58, 0xc1]);
        store(a, 0, s);
    }
    pins.push(guard);
    a.bytes(&[0x48, 0x81, 0xc4]);
    a.bytes(&size.to_le_bytes());
    a.jmp(pcs[jump + 1]);
    a.bind(miss);
    a.bytes(&[0x48, 0x81, 0xc4]);
    a.bytes(&size.to_le_bytes());
    a.jmp(pcs[head]);
    true
}

#[cfg(test)]
thread_local! {
    static TRIPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[test]
fn enters_native_loop() {
    use crate::{bytecode::Tier, Completion, Engine};
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    engine.set_tier_threshold(0);
    TRIPS.set(0);
    let result = engine
        .eval(
            r#"
        function dot(a,b,n) {
            let s=0;
            for (let i=0;i<n;i++) s+=a[i]*b[i];
            return s;
        }
        let a=[];
        for(let i=0;i<256;i++) a.push(i);
        dot(a,a,256);
    "#,
            false,
        )
        .unwrap();
    assert!(matches!(result, Completion::Value(_)));
    assert!(TRIPS.get() >= 250);
}
