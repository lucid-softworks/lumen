//! Scalar replacement for arithmetic arrows whose calls cannot run user code.
//! The VM still allocates each observable promise and queues each reaction.
use super::{Chunk, Op, Tier};
use crate::{
    ast::{Expr, Function, Pattern, Stmt},
    interpreter::{Completion, Interp, Reaction, MAX_EVAL_DEPTH},
    value::{Callable, Exotic, Gc, Property, Value},
};

#[derive(Clone, Copy)]
pub(crate) struct Arithmetic {
    op: crate::ast::Operator,
    left_input: bool,
    other: f64,
}

impl Arithmetic {
    fn parse(f: &Function, captured: impl FnOnce(&str) -> Option<f64>) -> Option<Self> {
        let [param] = f.params.as_slice() else {
            return None;
        };
        if !f.is_arrow || f.is_generator || param.rest || param.default.is_some() {
            return None;
        }
        let Pattern::Ident(param) = &param.pattern else {
            return None;
        };
        let [Stmt::Return(Some(Expr::Binary { op, left, right }))] = f.body.as_slice() else {
            return None;
        };
        if !matches!(**op, "+" | "-" | "*" | "/" | "%") {
            return None;
        }
        let input = |e: &Expr| matches!(e, Expr::Ident(n) if n.as_str() == param.as_str());
        let left_input = input(left);
        let other = if left_input {
            right
        } else if input(right) {
            left
        } else {
            return None;
        };
        let other = match &**other {
            Expr::Num(n) => *n,
            Expr::Ident(n) if !input(other) => captured(n.as_str())?,
            _ => return None,
        };
        Some(Self {
            op,
            left_input,
            other,
        })
    }

    // A foreign capability may reuse an existing pending promise. Keep the
    // general ToPrimitive/BigInt behavior if its value breaks the numeric guard.
    pub(crate) fn evaluate(self, i: &mut Interp, value: Value) -> Completion {
        if let Value::Num(n) = value {
            return Ok(Value::Num(self.apply(n)));
        }
        let other = Value::Num(self.other);
        if self.left_input {
            i.binary(self.op, value, other)
        } else {
            i.binary(self.op, other, value)
        }
    }

    fn apply(self, input: f64) -> f64 {
        let (a, b) = if self.left_input {
            (input, self.other)
        } else {
            (self.other, input)
        };
        match *self.op {
            "+" => a + b,
            "-" => a - b,
            "*" => a * b,
            "/" => a / b,
            "%" => crate::eval::js_mod(a, b),
            _ => unreachable!(),
        }
    }
}

fn eligible(i: &Interp) -> bool {
    i.tier != Tier::Interp
        && !i.multi_realm()
        && i.depth + 1 < MAX_EVAL_DEPTH
        && i.pending_tail.is_none()
        && !super::jit_opstat_enabled()
        && !super::jit_callstat_enabled()
}

/// Fuse GetMethod, creation of an unexposed arrow, and the intrinsic then call.
/// The only captured binding allowed here is the immutable per-iteration slot
/// already identified by MakeLoopClosure. A mutable capture must be read later.
pub(super) fn then(
    i: &mut Interp,
    chunk: &Chunk,
    pc: usize,
    slots: &[Value],
    source: &Value,
) -> Option<Value> {
    let (func, capture) = match chunk.ops.get(pc..)? {
        [Op::MakeLoopClosure(f, _, slot), Op::CallWithThis(1, _), ..] => (*f, Some(*slot as usize)),
        [Op::MakeClosure(f, _), Op::CallWithThis(1, _), ..] => (*f, None),
        _ => return None,
    };
    let f = &chunk.funcs[func as usize];
    if f.is_async || !eligible(i) {
        return None;
    }
    let arithmetic = Arithmetic::parse(f, |name| {
        let slot = capture?;
        if &*chunk.slot_names[slot] != name {
            return None;
        }
        slots[slot].as_num_opt()
    })?;
    {
        let obj = source.as_obj()?.try_borrow().ok()?;
        let Exotic::Promise(state) = &obj.exotic else {
            return None;
        };
        if !(state.status == 1 && matches!(state.value, Value::Num(_))
            || state.status == 0 && state.numeric_result)
        {
            return None;
        }
    }
    if !crate::builtins::promise::default_then(i, source) || !i.try_batch_calls(2) {
        return None;
    }
    let result = i.new_promise();
    if let Exotic::Promise(s) = &mut result.as_obj().unwrap().borrow_mut().exotic {
        // Carry the expected type along the chain. The job checks it again
        // before applying arithmetic.
        s.numeric_result = true;
    }
    i.attach_reaction(source, Reaction::Arithmetic(arithmetic, result.clone()));
    Some(result)
}

/// A pure async arrow with no suspension returns a fresh fulfilled promise
/// per input. Preflight the entire array before committing the first result.
pub(crate) fn map(
    i: &mut Interp,
    cb: &Value,
    src: &Gc,
    len: usize,
    result: &Value,
) -> Option<Completion> {
    if !(8..=4096).contains(&len) || !eligible(i) {
        return None;
    }
    let arithmetic = {
        let b = cb.as_obj()?.try_borrow().ok()?;
        let Callable::User(user) = &b.call else {
            return None;
        };
        if !user.func.is_async {
            return None;
        }
        Arithmetic::parse(&user.func, |name| {
            super::map_literal::lexical_number(&user.env, name)
        })?
    };
    let mut input = Vec::with_capacity(len);
    {
        let b = src.try_borrow().ok()?;
        if !b.props.eager_storage()
            || !b.props.all_indexed_data(len, |_, p| {
                let Value::Num(n) = p.value() else {
                    return false;
                };
                input.push(n);
                true
            })
        {
            return None;
        }
    }
    let out = result.as_obj()?;
    out.borrow_mut().props.reserve_dense_exact(len, false);
    for n in input {
        if let Err(e) = i.gc_check_amortized() {
            return Some(Err(e));
        }
        let promise = i.new_promise();
        i.resolve_promise(&promise, Value::Num(arithmetic.apply(n)));
        out.borrow_mut().props.push_dense(Property::plain(promise));
    }
    Some(Ok(result.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{interpreter::JobHandler, Completion, Engine};

    #[test]
    fn custom_capability_cannot_resolve_an_existing_chain() {
        let mut e = Engine::new();
        e.set_tier(Tier::Bytecode);
        e.set_tier_threshold(0);
        e.eval(
            r#"
            var log = [];
            async function test() {
                const p = Promise.resolve(1).then(n => n + 2);
                const next = p.then(n => n * 4);
                const resolve = x => log.push(x);
                function C(executor) { executor(resolve, () => {}); return p; }
                const token = Promise.withResolvers.call(C);
                log.push(token.promise === p, token.resolve === resolve);
                token.resolve('foreign');
                log.push(await next);
            }
            test();
        "#,
            false,
        )
        .unwrap();
        assert!(matches!(e.eval("log.join(',')", false).unwrap(),
            Completion::Value(v) if v == "true,true,foreign,12"));
    }

    #[test]
    fn arithmetic_guard_miss_uses_js_coercion() {
        let mut e = Engine::new();
        let add = Arithmetic {
            op: &"+",
            left_input: false,
            other: 2.0,
        };
        assert!(matches!(add.evaluate(&mut e.interp, Value::str("x")),
            Ok(Value::Str(s)) if &*s == "2x"));
        assert!(add
            .evaluate(&mut e.interp, Value::BigInt(1i64.into()))
            .is_err());
    }

    #[test]
    fn each_arithmetic_link_remains_a_separate_job() {
        let mut e = Engine::new();
        e.set_tier(Tier::Bytecode);
        e.set_tier_threshold(0);
        let script = crate::parser::parse_script(
            r#"
            var result;
            async function chain() {
                let p = Promise.resolve(3);
                for (const n of [2, 4, 7]) p = p.then(x => n - x);
                return await p;
            }
            chain().then(v => result = v);
            "#,
            false,
        )
        .unwrap_or_else(|e| panic!("{}", e.message));
        assert!(e.interp.run_program(&script).is_ok());
        for _ in 0..3 {
            assert_eq!(e.interp.microtasks.len(), 1);
            let job = e.interp.microtasks.pop_front().unwrap();
            assert!(matches!(job.handler, JobHandler::Arithmetic(_)));
            e.interp.gc_collect();
            e.interp.run_job(job, false);
        }
        assert!(matches!(
            e.interp.microtasks.front().unwrap().handler,
            JobHandler::Await
        ));
        e.interp.drain_microtasks();
        assert!(matches!(e.eval("result", false).unwrap(), Completion::Value(v) if v == "2"));
    }

    #[test]
    fn guards_preserve_mutation_coercion_species_and_order() {
        for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
            let mut e = Engine::new();
            e.set_tier(tier);
            e.set_tier_threshold(0);
            e.eval(
                r#"
                var log = [];
                async function test() {
                    let bias = 1;
                    let p = Promise.resolve(1);
                    let a = p.then(x => x + bias);
                    bias = 9;
                    let b = p.then(x => x + 1).then(x => x * 2);
                    Promise.resolve().then(() => log.push("tick"));
                    let c = Promise.resolve("x").then(x => x + 4);
                    let d = Promise.resolve(3);
                    d.constructor = {get [Symbol.species]() {log.push("species"); return Promise;}};
                    let f = d.then(x => x + 5);
                    p.then = fn => { log.push("own"); return fn(8); };
                    let g = p.then(x => x - 1);
                    log.push((await Promise.all([a,b,c,f,g])).join('/'));
                }
                test();
            "#,
                false,
            )
            .unwrap();
            assert!(
                matches!(e.eval("log.join(',')", false).unwrap(), Completion::Value(v) if v == "species,own,tick,10/4/x4/8/7")
            );
        }
    }

    #[test]
    fn async_map_preserves_identity_and_rechecks_accessors() {
        let mut e = Engine::new();
        e.set_tier(Tier::Bytecode);
        e.set_tier_threshold(0);
        e.eval(
            r#"
            var log = [];
            async function test() {
                let bias = 2;
                const a = [1,1,2,3,4,5,6,7];
                const cb = async x => x + bias;
                const mapped = a.map(cb);
                log.push(mapped[0] !== mapped[1], mapped[1] instanceof Promise);
                Object.defineProperty(a, 3, {get() { bias = 5; return 3; }});
                const second = a.map(cb);
                log.push((await Promise.all(mapped)).join('/'));
                log.push((await Promise.all(second)).join('/'));
            }
            test();
        "#,
            false,
        )
        .unwrap();
        assert!(
            matches!(e.eval("log.join(',')", false).unwrap(), Completion::Value(v) if v == "true,true,3/3/4/5/6/7/8/9,3/3/4/8/9/10/11/12")
        );
    }
}
