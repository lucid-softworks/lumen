//! Collapse counted loops whose only effect is a 32-bit affine recurrence.
//! Enter at the back edge so the first iteration has already performed any
//! initial coercions and warmed the name cache. No values are cached across runs.
use super::{Chunk, Env, Interp, Op, UpdKind, Value};
use crate::value::{Callable, Exotic};
use std::{num::Wrapping, rc::Rc};

#[derive(Clone, Copy)]
struct Affine {
    scale: Wrapping<u32>,
    bias: Wrapping<u32>,
}

impl Affine {
    fn repeat(mut self, mut x: Wrapping<u32>, mut count: u32) -> u32 {
        // Binary exponentiation under composition. Squaring ax+b gives
        // a²x + ab+b, with all operations in Z/(2^32).
        while count != 0 {
            if count & 1 != 0 {
                x = self.scale * x + self.bias;
            }
            self.bias += self.scale * self.bias;
            self.scale *= self.scale;
            count >>= 1;
        }
        x.0
    }
}

pub(super) struct Plan {
    jump: usize,
    counter: u16,
    limit: Op,
    state: u16,
    step: Affine,
    unsigned: bool,
    imul: Option<u32>,
}

pub(super) fn plans(ops: &[Op], constants: &[Value], names: &[Rc<str>]) -> Box<[Plan]> {
    ops.iter()
        .enumerate()
        .filter_map(|(jump, op)| {
            let Op::Jump(head) = *op else { return None };
            let body = ops.get(head as usize..jump)?;
            parse(body, jump, constants, names)
        })
        .collect()
}

fn parse(body: &[Op], jump: usize, constants: &[Value], names: &[Rc<str>]) -> Option<Plan> {
    if body.len() > 64 {
        return None;
    }
    let [Op::LoadLocal(counter), limit, Op::Lt, Op::JumpIfFalse(exit), expr @ .., Op::StoreLocal(state), Op::UpdateLocal(index, UpdKind::IncDiscard)] =
        body
    else {
        return None;
    };
    if *exit as usize != jump + 1 || index != counter || state == counter {
        return None;
    }
    match limit {
        Op::Const(_) => {}
        Op::LoadLocal(s) if s != state && s != counter => {}
        _ => return None,
    }
    let (step, unsigned, imul) = expression(expr, *state, constants, names)?;
    Some(Plan {
        jump,
        counter: *counter,
        limit: *limit,
        state: *state,
        step,
        unsigned,
        imul,
    })
}

// Each leaf and each bitwise result has magnitude <= 2^32. Between
// truncations the only unbounded operations are + and -, so even a sum
// of all 64 leaves is exactly representable in binary64. Require an
// explicit final truncation to determine the observable sign.
fn expression(
    ops: &[Op],
    state: u16,
    constants: &[Value],
    names: &[Rc<str>],
) -> Option<(Affine, bool, Option<u32>)> {
    let unsigned = match ops.last()? {
        Op::UShr => true,
        Op::Shl | Op::Shr | Op::BitOr | Op::CallWithThis(..) => false,
        _ => return None,
    };
    let mut stack = Vec::new();
    let mut imul = None;
    let mut base = None;
    let mut iter = ops.iter();
    while let Some(&op) = iter.next() {
        let value = match op {
            Op::LoadLocal(s) if s == state => Affine {
                scale: Wrapping(1),
                bias: Wrapping(0),
            },
            Op::Const(k) => {
                let Value::Num(n) = constants[k as usize] else {
                    return None;
                };
                Affine {
                    scale: Wrapping(0),
                    bias: word(n)?,
                }
            }
            Op::LoadName(_, cache) if imul.is_none() => {
                let Op::GetMethod(key, _) = *iter.next()? else {
                    return None;
                };
                if &*names[key as usize] != "imul" {
                    return None;
                }
                imul = Some(cache);
                base = Some(stack.len());
                continue;
            }
            _ => {
                let r: Affine = stack.pop()?;
                let l: Affine = stack.pop()?;
                if stack.len() < base.unwrap_or(0) {
                    return None;
                }
                match op {
                    Op::Add => Affine {
                        scale: l.scale + r.scale,
                        bias: l.bias + r.bias,
                    },
                    Op::Sub => Affine {
                        scale: l.scale - r.scale,
                        bias: l.bias - r.bias,
                    },
                    Op::CallWithThis(2, _) if base.take()? == stack.len() => {
                        if l.scale.0 != 0 && r.scale.0 != 0 {
                            return None;
                        }
                        Affine {
                            scale: l.scale * r.bias + r.scale * l.bias,
                            bias: l.bias * r.bias,
                        }
                    }
                    Op::Shl if r.scale.0 == 0 => {
                        let shift = (r.bias.0 & 31) as usize;
                        Affine {
                            scale: l.scale << shift,
                            bias: l.bias << shift,
                        }
                    }
                    Op::BitOr if r.scale.0 == 0 && r.bias.0 == 0 => l,
                    Op::Shr | Op::UShr if r.scale.0 == 0 && r.bias.0 & 31 == 0 => l,
                    _ => return None,
                }
            }
        };
        stack.push(value);
    }
    if base.is_some() || stack.len() != 1 {
        return None;
    }
    Some((stack[0], unsigned, imul))
}

fn word(n: f64) -> Option<Wrapping<u32>> {
    let i = n as i64;
    (i as f64 == n && (i32::MIN as i64..=u32::MAX as i64).contains(&i))
        .then_some(Wrapping(i as u32))
}

fn is_imul(chunk: &Chunk, i: &Interp, env: &Env, cache: u32) -> Option<()> {
    let Value::Obj(receiver) = chunk.name_ic_hit(i, env, cache)? else {
        return None;
    };
    let obj = receiver.try_borrow().ok()?;
    if i.multi_realm()
        || !obj.ic_plain.get()
        || !matches!(obj.exotic, Exotic::None)
        || !i.ordinary_get_ptr(Rc::as_ptr(&receiver) as usize)
    {
        return None;
    }
    let prop = obj.props.get("imul")?;
    if prop.accessor() {
        return None;
    }
    let Value::Obj(f) = prop.value() else {
        return None;
    };
    let function = f.try_borrow().ok()?;
    (i.ordinary_get_ptr(Rc::as_ptr(&f) as usize)
        && matches!(function.call, Callable::Native(nf) if nf as usize == crate::builtins::nf_math_imul as *const () as usize)).then_some(())
}

pub(super) fn run(
    chunk: &Chunk,
    jump: usize,
    i: &mut Interp,
    env: &Env,
    slots: &mut [Value],
) -> bool {
    if i.is_interrupted() {
        return false;
    }
    let Some(p) = chunk.affine_loops.iter().find(|p| p.jump == jump) else {
        return false;
    };
    let limit = match p.limit {
        Op::Const(k) => &chunk.consts[k as usize],
        Op::LoadLocal(s) => &slots[s as usize],
        _ => unreachable!(),
    };
    let (Value::Num(end), Value::Num(start), Value::Num(x)) =
        (limit, &slots[p.counter as usize], &slots[p.state as usize])
    else {
        return false;
    };
    let (Some(x), end_i, start_i) = (word(*x), *end as i32, *start as i32) else {
        return false;
    };
    if end_i as f64 != *end || start_i as f64 != *start || end_i <= start_i {
        return false;
    }
    let count = end_i.abs_diff(start_i);
    if let Some(cache) = p.imul {
        if is_imul(chunk, i, env, cache).is_none() || !i.try_batch_calls(count) {
            return false;
        }
    }
    #[cfg(test)]
    tests::BATCHED.with(|n| n.set(n.get() + count as u64));
    let result = p.step.repeat(x, count);
    slots[p.counter as usize] = Value::Num(end_i as f64);
    slots[p.state as usize] = Value::Num(if p.unsigned {
        result as f64
    } else {
        result as i32 as f64
    });
    true
}

#[cfg(lumen_jit)]
impl Chunk {
    pub(crate) fn has_affine_loop(&self, jump: usize) -> bool {
        self.affine_loops.iter().any(|p| p.jump == jump)
    }

    /// Safety: the active JIT frame owns the environment and wide local
    /// slots. No JS runs and no values are published on a guard miss.
    pub(crate) unsafe extern "C" fn jit_affine_loop(
        raw: *mut crate::jit::JitCtx,
        jump: u32,
    ) -> bool {
        let ctx = &mut *raw;
        if ctx.env_raw.is_null() || ctx.opstat_enabled || ctx.callstat_enabled {
            return false;
        }
        let env = std::mem::ManuallyDrop::new(Rc::from_raw(ctx.env_raw.cast()));
        run(
            &*ctx.chunk,
            jump as usize,
            &mut *ctx.interp,
            &env,
            std::slice::from_raw_parts_mut(ctx.slots, ctx.n_slots),
        )
    }
}

#[cfg(test)]
mod tests {
    use crate::{ast::Stmt, bytecode::Tier, Completion, Engine};

    thread_local! {
        pub(super) static BATCHED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    }

    fn evaluate(source: &str, tier: Tier) -> String {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        BATCHED.with(|n| n.set(0));
        match engine
            .eval(source, false)
            .unwrap_or_else(|e| panic!("{}", e.message))
        {
            Completion::Value(value) => value,
            Completion::Throw { name, message } => panic!("{name}: {message}"),
        }
    }

    #[test]
    fn signed_and_unsigned_recurrences_match_the_interpreter() {
        let source = r#"
            function mix(x, n) {
                for (var i = -3; i < n; i++) x = (19 - Math.imul(7, x + 5)) >>> 0;
                return x + ":" + i;
            }
            function signed(x, n) {
                for (var i = 0; i < n; i++) x = Math.imul(x, 4294967295);
                return x;
            }
            function shift(x, n) {
                for (var i = 1; i < n; i++) x = (x + (x << 5) - 97) | 0;
                return x;
            }
            var out = [];
            for (var n of [-4,-2,0,1,2,7,32,255,513,5.5]) {
                out.push(mix(4294967295,n),signed(-2147483647,n),shift(2147483647,n));
            }
            out.join(",")
        "#;
        let expected = evaluate(source, Tier::Interp);
        for tier in [Tier::Bytecode, Tier::Jit] {
            assert_eq!(evaluate(source, tier), expected);
            if !cfg!(lumen_jit) && matches!(tier, Tier::Jit) {
                continue;
            }
            BATCHED.with(|n| assert!(n.get() >= 1500, "only {} steps batched", n.get()));
        }
    }

    #[test]
    fn rechecks_the_live_builtin_after_coercion_and_between_calls() {
        let source = r#"
            function mix(x) {
                for (var i = 0; i < 11; i++) x = (Math.imul(x, 3) + 1) >>> 0;
                return x;
            }
            var original = Math, mul = Math.imul, calls = 0, reads = 0;
            var out = [mix(9)];
            function custom(x,y) { calls++; return x-y; }
            out.push(mix({valueOf(){ Math.imul = custom; return 7; }}), calls);
            Math = {get imul(){ reads++; return mul; }};
            out.push(mix(9), reads);
            Math = new Proxy({imul:mul},{get(t,k){ reads++; return t[k]; }});
            out.push(mix(9), reads);
            Math = original;
            Math.imul = mul;
            out.push(mix(9));
            out.join(",")
        "#;
        let expected = evaluate(source, Tier::Interp);
        for tier in [Tier::Bytecode, Tier::Jit] {
            assert_eq!(evaluate(source, tier), expected);
            if !cfg!(lumen_jit) && matches!(tier, Tier::Jit) {
                continue;
            }
            BATCHED.with(|n| assert_eq!(n.get(), 20));
        }
    }

    #[test]
    fn declines_lossy_or_effectful_updates() {
        let source = r#"
            function square(x) { for(var i=0;i<20;i++) x=Math.imul(x,x); }
            function double(x) { for(var i=0;i<20;i++) x=(x*9)>>>0; }
            function high(x) { for(var i=0;i<20;i++) x=(x+3)>>>1; }
            function alias(x) { for(var i=0;i<x;i++) x=(x-1)|0; }
            function effect(x) { for(var i=0;i<20;i++) x=(x+f())|0; }
            function wide(x) { for(var i=0;i<20;i++) x=(x+1); }
        "#;
        for stmt in
            crate::parser::parse_script(source, false).unwrap_or_else(|e| panic!("{}", e.message))
        {
            let Stmt::FuncDecl(f) = stmt else { panic!() };
            assert!(crate::bytecode::compile(&f)
                .unwrap()
                .affine_loops
                .is_empty());
        }
    }

    #[test]
    fn batch_respects_gc_polls_and_call_depth() {
        let mut engine = Engine::new();
        let i = &mut engine.interp;
        i.gc_tick = u32::MAX - 1;
        i.gc_next = -1;
        assert!(i.try_batch_calls(1));
        assert!(!i.try_batch_calls(1));
        assert_eq!(i.gc_tick, u32::MAX);
        i.gc_next = i64::MAX;
        i.scope_gc_next = usize::MAX;
        assert!(i.try_batch_calls(2));
        assert_eq!(i.gc_tick, 1);
        i.depth = crate::interpreter::MAX_EVAL_DEPTH;
        assert!(!i.try_batch_calls(1));
        assert_eq!(i.gc_tick, 1);
    }
}
