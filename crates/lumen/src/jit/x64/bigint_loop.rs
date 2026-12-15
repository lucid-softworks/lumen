//! Guarded unboxed BigInt loops.
//! Evaluate invariant operands once at entry. On any miss the original header
//! sees untouched slots, and backedges bypass the probe.
#[path = "bigint_loop/euclid.rs"]
mod euclid;
#[path = "bigint_loop/modular.rs"]
mod modular;
pub(crate) use modular::Plan;
#[path = "bigint_loop/words.rs"]
mod words;
use super::{Asm, Op, Source, UpdKind};
use crate::{bigint::JsBigInt, jit::JitCtx, value::Value};

pub(super) fn emit(a: &mut Asm, source: &Source<'_>, head: usize, jump: usize) -> bool {
    let ops = &source.jit_ops()[head..jump];
    let counted = match ops {
        [Op::LoadLocal(i), bound @ (Op::Const(_) | Op::LoadLocal(_)), Op::Lt | Op::Le, Op::JumpIfFalse(exit), expr @ .., Op::UpdateLocal(j, UpdKind::IncDiscard)] =>
        {
            i == j
                // A numeric limit can be overwritten with a BigInt in the body.
                && !matches!(bound, Op::LoadLocal(s) if s == i || expr.iter().any(
                    |op| matches!(op, Op::StoreLocal(t) | Op::Tdz(t) if s == t)
                ))
                && *exit as usize == jump + 1
                && expr.iter().any(|op| {
                    matches!(op, Op::Mod | Op::BitXor | Op::BitAnd | Op::BitOr)
                        || matches!(op, Op::Const(k) if source.constant(*k).is_none())
                })
                && expr.iter().all(|op| {
                    matches!(
                        op,
                        Op::LoadLocal(_)
                            | Op::StoreLocal(_)
                            | Op::Const(_)
                            | Op::Add
                            | Op::Sub
                            | Op::Mul
                            | Op::Mod
                            | Op::Neg
                            | Op::Div
                            | Op::LoadName(..)
                            | Op::Tdz(_)
                            | Op::BitXor
                            | Op::BitAnd
                            | Op::BitOr
                            | Op::Shl
                            | Op::Shr
                    )
                })
        }
        _ => false,
    };
    let pairs = matches!(
        ops,
        [
            Op::LoadLocal(_),
            _,
            Op::GetProp(..),
            Op::Lt,
            Op::JumpIfFalse(_),
            ..
        ]
    ) && ops.iter().any(|op| matches!(op, Op::DestructureArr(2)))
        && ops.iter().any(|op| matches!(op, Op::Mod));
    if !counted && !pairs && euclid::slots(ops, jump + 1).is_none() {
        return false;
    }
    a.bytes(&[0x4c, 0x89, 0xe7, 0xbe]); // rdi = context, esi = header
    a.bytes(&(head as u32).to_le_bytes());
    a.bytes(&[0xba]); // edx = backedge
    a.bytes(&(jump as u32).to_le_bytes());
    a.bytes(&[0x48, 0xb8]);
    a.bytes(&(run as *const () as usize).to_le_bytes());
    a.bytes(&[0xff, 0xd0]);
    true
}

fn limb(v: &Value) -> Option<u64> {
    let Value::BigInt(n) = v else { return None };
    u64::try_from(n.to_i128()?).ok()
}

fn index(v: &Value) -> Option<u32> {
    let Value::Num(n) = *v else { return None };
    let i = n as u32;
    (i as f64 == n).then_some(i)
}

unsafe extern "C" fn run(ctx: &JitCtx, head: u32, jump: u32) {
    if ctx.slots_packed || ctx.opstat_enabled {
        return;
    }
    let chunk = &*ctx.chunk;
    let ops = &chunk.jit_ops()[head as usize..jump as usize];
    let locals = std::slice::from_raw_parts_mut(ctx.slots, ctx.n_slots);
    if matches!(ops.get(2), Some(Op::GetProp(..))) {
        euclid::reduce(ctx, locals, head as usize, jump as usize);
        return;
    }
    if let Some(plan) = euclid::slots(ops, jump as usize + 1) {
        if limb(chunk.graph_const(plan.3)) == Some(0) {
            euclid::run(locals, plan);
        }
        return;
    }
    let [Op::LoadLocal(i), bound, cmp, _, body @ .., _] = ops else {
        return;
    };
    let operand = |op: &Op| match *op {
        Op::Const(k) => Some(chunk.graph_const(k)),
        Op::LoadLocal(s) => locals.get(s as usize),
        _ => None,
    };
    let Some(start) = index(&locals[*i as usize]) else {
        return;
    };
    let Some(end) = operand(bound)
        .and_then(index)
        .and_then(|b| b.checked_add(matches!(cmp, Op::Le) as u32))
    else {
        return;
    };
    if start >= end {
        return;
    }
    if body
        .iter()
        .any(|op| matches!(op, Op::BitAnd | Op::BitXor | Op::BitOr))
    {
        let resolve = |op| match op {
            Op::Const(k) => Some(chunk.graph_const(k).clone()),
            Op::LoadName(_, cache) => name(ctx, cache),
            _ => None,
        };
        if words::run(body, locals, *i, end - start, resolve).is_some() {
            locals[*i as usize] = Value::Num(end as f64);
        }
        return;
    }
    if let Some((acc, result, sum)) =
        polynomial(chunk, head as usize, body, *i, operand, end - start)
    {
        #[cfg(test)]
        HITS.set(HITS.get() + 1);
        if let Value::BigInt(n) = &mut locals[acc as usize] {
            n.assign_i128(result);
        }
        if let Some((slot, value)) = sum {
            if let Value::BigInt(n) = &mut locals[slot as usize] {
                n.assign_i128(value);
            }
        }
        locals[*i as usize] = Value::Num(end as f64);
    }
}

// The active frame pins its environment. Cache misses and observable reads
// always resume at the ordinary header before any writes have taken place.
unsafe fn name(ctx: &JitCtx, cache: u32) -> Option<Value> {
    let env = std::mem::ManuallyDrop::new(std::rc::Rc::from_raw(ctx.env_raw.cast()));
    (*ctx.chunk).name_ic_hit(&*ctx.interp, &env, cache)
}

fn integer(value: &Value) -> Option<i128> {
    let Value::BigInt(x) = value else { return None };
    x.to_i128()
}

// Literal coefficients and divisors never change within a chunk. Compile
// them once. Dynamic local operands are always read from the active frame.
// No input/output pairs or JS references are retained.
fn polynomial<'a>(
    chunk: &crate::bytecode::Chunk,
    head: usize,
    body: &[Op],
    counter: u16,
    operand: impl Fn(&Op) -> Option<&'a Value>,
    count: u32,
) -> Option<(u16, i128, Option<(u16, i128)>)> {
    let plans = chunk.bigint_plans.get_or_init(|| {
        let ops = chunk.jit_ops();
        ops.iter()
            .enumerate()
            .filter_map(|(jump, op)| {
                let Op::Jump(start) = *op else { return None };
                let start = start as usize;
                let [Op::LoadLocal(i), _, _, Op::JumpIfFalse(exit), expr @ .., Op::UpdateLocal(j, UpdKind::IncDiscard)] =
                    ops.get(start..jump)?
                else { return None };
                if i != j || *exit as usize != jump + 1 || expr.len() > 64 {
                    return None;
                }
                parse(start, expr, *i, |op| match *op {
                    Op::Const(k) => Some(chunk.graph_const(k)),
                    _ => None,
                })
            })
            .collect()
    });
    let dynamic;
    let plan = if let Some(p) = plans.iter().find(|p| p.head == head) {
        p
    } else {
        dynamic = parse(head, body, counter, &operand)?;
        &dynamic
    };
    let acc = plan.acc;
    let input = integer(operand(&Op::LoadLocal(acc))?)?;
    let (result, delta) = plan.evaluate(input, count)?;
    let total = if let Some(s) = plan.sum {
        let init = integer(operand(&Op::LoadLocal(s))?)?;
        Some((s, init.checked_add(delta)?))
    } else {
        None
    };
    Some((acc, result, total))
}

fn parse<'a>(
    head: usize,
    body: &[Op],
    counter: u16,
    operand: impl Fn(&Op) -> Option<&'a Value>,
) -> Option<Plan> {
    let store = body.iter().position(|op| matches!(op, Op::StoreLocal(_)))?;
    let Op::StoreLocal(acc) = body[store] else {
        return None;
    };
    if acc == counter {
        return None;
    }
    let sum = match &body[store + 1..] {
        [] => None,
        [Op::LoadLocal(s), Op::LoadLocal(x), d, neg @ .., Op::Div, Op::Add, Op::StoreLocal(t)]
            if s == t && *x == acc && *s != acc && *s != counter =>
        {
            let mut divisor = i64::try_from(integer(operand(d)?)?).ok()?;
            if divisor == 0 || matches!(d,Op::LoadLocal(v) if v==s || *v==acc) {
                return None;
            }
            match neg {
                [Op::Neg] => divisor = divisor.checked_neg()?,
                [] => (),
                _ => return None,
            }
            Some((*s, divisor))
        }
        _ => return None,
    };
    let invariant = |op: &Op| {
        if matches!(op,Op::LoadLocal(s) if *s==acc || sum.is_some_and(|(t,_)|t==*s)) {
            return None;
        }
        integer(operand(op)?)
    };
    Plan::parse(head, &body[..store], acc, invariant, sum)
}

#[cfg(test)]
thread_local! { static HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

#[test]
fn counted_bigint_updates_and_guard_misses() {
    use crate::{bytecode::Tier, Completion, Engine};
    let source = r#"
        function step(x, factor, divisor, start, limit) {
            let i = start;
            for (; i <= limit; i++) x = (3n + factor * (x + x)) % divisor;
            return x + ':' + i;
        }
        function grow(x, n) {
            for(let i=0; i<n; i++) x = (x + 4n) * 2n;
            return x;
        }
        function square(x) {
            for(let i=0; i<3; i++) x = x * x + 1n;
            return x;
        }
        let out = [];
        for (let n of [0,1,2,5,18,103]) {
            out.push(step(17n, 9n, 101n, 1, n), grow(2n,n));
        }
        out.push(step(18446744073709551615n, 5n, 18446744073709551557n, 0, 15));
        out.push(step(-5n, 7n, 11n, 0, 8), step(1n<<95n, 2n, 9n, 0, 5));
        out.push(step(3n, 9n, -11n, 1.5, 4), square(2n));
        let effects = 0;
        let factor = {valueOf() { effects++; return 4n; }};
        out.push(step(5n, factor, 7n, 0, 3), effects);
        try { step(1n, 3n, 0n, 1, 3); } catch(e) { out.push(e.name); }
        try { step(1n, 3, 9n, 1, 3); } catch(e) { out.push(e.name); }
        out.join('|')
    "#;
    let mut expected = None;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        HITS.set(0);
        let Completion::Value(value) = engine.eval(source, false).unwrap() else {
            panic!("unexpected throw in {tier:?}");
        };
        assert_eq!(&value, expected.get_or_insert(value.clone()), "{tier:?}");
        if matches!(tier, Tier::Jit) {
            assert!(HITS.get() > 0);
        }
    }
}
