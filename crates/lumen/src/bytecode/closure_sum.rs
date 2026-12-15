//! Scalar replacement for nonescaping unary arrows in counted reductions.
//! Evaluate the straight-line prefix and one symbolic iteration. No JS object
//! identities or argument values survive compilation.
use super::{Chunk, Op, UpdKind, Value};
use crate::ast::{Expr, Function, Pattern, Stmt};

const EXACT: i64 = (1 << 53) - 1;
const INPUT: i64 = 1 << 31;

// a * argument + b * counter + c. The absolute bound counts every
// occurrence, including terms which cancel, so it also covers intermediates.
#[derive(Clone, Copy)]
struct Linear {
    a: i64,
    b: i64,
    c: i64,
    bound: i64,
}

impl Linear {
    fn literal(n: f64) -> Option<Self> {
        let c = n as i32;
        ((c as f64).to_bits() == n.to_bits()).then_some(Self {
            a: 0,
            b: 0,
            c: c.into(),
            bound: i64::from(c).abs(),
        })
    }

    fn combine(self, rhs: Self, subtract: bool) -> Option<Self> {
        let sign = if subtract { -1 } else { 1 };
        let bound = self.bound + rhs.bound;
        (bound <= EXACT).then_some(Self {
            a: self.a + sign * rhs.a,
            b: self.b + sign * rhs.b,
            c: self.c + sign * rhs.c,
            bound,
        })
    }
}

#[derive(Clone)]
enum Local<'a> {
    Number(Linear),
    Arrow(&'a Function, Vec<(&'a str, Linear)>),
}

impl<'a> Local<'a> {
    fn number(&self) -> Option<Linear> {
        match self {
            Self::Number(n) => Some(*n),
            _ => None,
        }
    }

    fn call(self, arg: Linear) -> Option<Self> {
        let Self::Arrow(f, mut env) = self else {
            return None;
        };
        let [param] = f.params.as_slice() else {
            return None;
        };
        let Pattern::Ident(name) = &param.pattern else {
            return None;
        };
        if !f.is_arrow || f.is_async || f.is_generator || param.default.is_some() || param.rest {
            return None;
        }
        let [Stmt::Return(Some(expr))] = f.body.as_slice() else {
            return None;
        };
        env.push((name, arg));
        Self::eval(expr, &env, 32)
    }

    fn eval(expr: &'a Expr, env: &[(&'a str, Linear)], depth: u8) -> Option<Self> {
        let next = depth.checked_sub(1)?;
        let n = match expr {
            Expr::Func(f) => return Some(Self::Arrow(f, env.to_vec())),
            Expr::Paren(e) => return Self::eval(e, env, next),
            Expr::Ident(name) => env.iter().rev().find(|(k, _)| *k == name.as_str())?.1,
            Expr::Num(n) => Linear::literal(*n)?,
            Expr::Binary { op, left, right } if matches!(**op, "+" | "-") => {
                Self::eval(left, env, next)?
                    .number()?
                    .combine(Self::eval(right, env, next)?.number()?, **op == "-")?
            }
            _ => return None,
        };
        Some(Self::Number(n))
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Plan {
    pub(crate) scale: i64,
    pub(crate) bias: i64,
    pub(crate) calls: u32,
}

impl Plan {
    pub(crate) fn build(c: &Chunk) -> Option<Self> {
        if c.funcs.is_empty() || c.n_params != 1 || c.needs_env() || c.ops.len() > 128 {
            return None;
        }
        let [prefix @ .., Op::Jump(head), Op::LoadLocal(result), Op::Return, Op::ReturnUndef] =
            c.ops.as_slice()
        else {
            return None;
        };
        let (init, body) = prefix.split_at_checked(*head as usize)?;
        let [Op::LoadLocal(counter), limit, Op::Lt, Op::JumpIfFalse(exit), Op::LoadLocal(acc), rhs @ .., op @ (Op::Add | Op::Sub), Op::StoreLocal(dst), Op::UpdateLocal(index, UpdKind::IncDiscard)] =
            body
        else {
            return None;
        };
        if *exit as usize != prefix.len() + 1
            || counter != index
            || acc != dst
            || acc != result
            || counter == acc
            || matches!(limit, Op::LoadLocal(s) if s == acc || s == counter)
        {
            return None;
        }
        let mut slots = vec![None; c.n_slots];
        slots[0] = Some(Local::Number(Linear {
            a: 1,
            b: 0,
            c: 0,
            bound: INPUT,
        }));
        let mut stack = Vec::new();
        let mut calls = 0u32;
        for &op in init {
            match op {
                Op::Tdz(s) => slots[s as usize] = None,
                Op::StoreLocal(s) => slots[s as usize] = Some(stack.pop()?),
                _ => step(c, op, &slots, &mut stack, &mut calls)?,
            }
        }
        if !stack.is_empty() {
            return None;
        }
        step(c, *limit, &slots, &mut stack, &mut calls)?;
        let end = stack.pop()?.number()?;
        let start = slots[*counter as usize].as_ref()?.number()?;
        let initial = slots[*acc as usize].take()?.number()?;
        if start.a != 0 || end.a != 0 || end.c <= start.c {
            return None;
        }
        let count = end.c - start.c;
        let bound = start.c.abs().max(end.c.abs());
        slots[*counter as usize] = Some(Local::Number(Linear {
            a: 0,
            b: 1,
            c: 0,
            bound,
        }));
        let mut per_iteration = 0;
        for &op in rhs {
            step(c, op, &slots, &mut stack, &mut per_iteration)?;
        }
        let [Local::Number(term)] = stack.as_slice() else {
            return None;
        };
        if per_iteration == 0 || term.bound > (EXACT - initial.bound) / count {
            return None;
        }
        // Divide the even factor first. The absolute bound above covers
        // the entire progression, including every partial sum.
        let pair = start.c + end.c - 1;
        let indices = if count % 2 == 0 {
            (count / 2).checked_mul(pair)?
        } else {
            count.checked_mul(pair / 2)?
        };
        let sign = if matches!(op, Op::Sub) { -1 } else { 1 };
        Some(Self {
            scale: initial.a + sign * count * term.a,
            bias: initial.c + sign * (count * term.c + indices * term.b),
            calls: calls.checked_add(per_iteration.checked_mul(u32::try_from(count).ok()?)?)?,
        })
    }

    pub(crate) fn run(&self, i: &mut super::Interp, args: &[Value]) -> Option<Value> {
        let [Value::Num(n)] = args else { return None };
        let x = *n as i32;
        if (x as f64).to_bits() != n.to_bits()
            || i.depth + 1 >= crate::interpreter::MAX_EVAL_DEPTH
            || !i.try_batch_calls(self.calls.checked_add(1)?)
        {
            return None;
        }
        Some(Value::Num((self.scale * i64::from(x) + self.bias) as f64))
    }
}

fn step<'a>(
    c: &'a Chunk,
    op: Op,
    slots: &[Option<Local<'a>>],
    stack: &mut Vec<Local<'a>>,
    calls: &mut u32,
) -> Option<()> {
    let v = match op {
        Op::MakeClosure(k, _) => Local::Arrow(&c.funcs[k as usize], Vec::new()),
        Op::LoadLocal(s) => slots[s as usize].clone()?,
        Op::Const(k) => {
            let Value::Num(n) = c.consts[k as usize] else {
                return None;
            };
            Local::Number(Linear::literal(n)?)
        }
        Op::Call(1, _) => {
            let arg = stack.pop()?.number()?;
            *calls += 1;
            stack.pop()?.call(arg)?
        }
        Op::Add | Op::Sub => {
            let rhs = stack.pop()?.number()?;
            Local::Number(stack.pop()?.number()?.combine(rhs, matches!(op, Op::Sub))?)
        }
        _ => return None,
    };
    stack.push(v);
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{bytecode::Tier, Completion, Engine};

    fn plan(source: &str) -> Option<Plan> {
        let script =
            crate::parser::parse_script(source, false).unwrap_or_else(|e| panic!("{}", e.message));
        let Stmt::FuncDecl(f) = &script[0] else {
            panic!()
        };
        Plan::build(super::super::compile(f)?.as_ref())
    }

    #[test]
    fn nested_captures_and_shadowing() {
        let p = plan(
            "function reduce(x) {
            const make = a => b => t => a - b + t;
            const f = make(x)(3), g = (a => a => a + 1)(x);
            let total = 17;
            for (let j = 2; j < 13; ++j) total -= f(j) + g(j);
            return total;
        }",
        )
        .unwrap();
        let mut engine = Engine::new();
        for n in [i32::MIN, -7, 0, 15, i32::MAX] {
            let result = p.run(&mut engine.interp, &[Value::Num(n as f64)]).unwrap();
            assert!(matches!(result, Value::Num(v) if v == 17. - 11. * (n as f64 + 12.)));
        }
        assert_eq!(p.calls, 25);
    }

    #[test]
    fn guards_leave_failed_calls_untouched() {
        let p = plan(
            "function fold(x) {
            const make = a => k => a - k, f = make(x);
            let s = 0;
            for (let k=0; k<300; k++) s += f(k);
            return s;
        }",
        )
        .unwrap();
        let mut engine = Engine::new();
        let i = &mut engine.interp;
        i.gc_tick = 9;
        for n in [-0., 0.25, f64::NAN, f64::INFINITY, 2147483648.] {
            assert!(p.run(i, &[Value::Num(n)]).is_none());
        }
        assert!(p.run(i, &[]).is_none());
        assert!(p.run(i, &[Value::Null]).is_none());
        i.depth = crate::interpreter::MAX_EVAL_DEPTH - 1;
        assert!(p.run(i, &[Value::Num(3.)]).is_none());
        i.depth = 0;
        i.gc_next = -1;
        assert!(p.run(i, &[Value::Num(3.)]).is_none());
        assert_eq!(i.gc_tick, 9);
    }

    #[test]
    fn rejects_dynamic_bounds_effects_and_inexact_sums() {
        for (body, limit) in [
            ("a => k => ++a", "10"),
            ("a => k => a + globalValue", "10"),
            ("a => async k => a + k", "10"),
            ("a => k => (escaped = k)", "10"),
            ("a => k => a + k", "s"),
            ("a => k => a + k", "10000000"),
        ] {
            assert!(plan(&format!(
                "function fold(x) {{
                const make = {body}, f = make(x);
                let s = 5;
                for (let k=1; k<{limit}; ++k) s += f(k);
                return s;
            }}"
            ))
            .is_none());
        }
    }

    #[test]
    fn hot_calls_preserve_coercion_and_live_inputs() {
        let src = r#"
            function fold(arg) {
                const make = a => k => a + k, f = make(arg);
                let s = 4;
                for(let k=1;k<8;++k) s += f(k);
                return s;
            }
            function hot(x) {
                let v;
                for(let j=0;j<80;++j) v=fold(x);
                return v;
            }
            let calls = 0;
            [hot(9),hot(-4),hot(0.5),hot("x"),hot({valueOf(){return ++calls}}),
             calls,hot(2147483647),hot(-0),hot(9007199254740992)].join("|")
        "#;
        let eval = |tier| {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(0);
            let Completion::Value(value) = engine
                .eval(src, false)
                .unwrap_or_else(|e| panic!("{}", e.message))
            else {
                panic!()
            };
            value
        };
        assert_eq!(eval(Tier::Jit), eval(Tier::Interp));
    }
}
