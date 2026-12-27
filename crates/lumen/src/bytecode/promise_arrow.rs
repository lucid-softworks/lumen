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

/// Every fused path here skips promises or jobs that promise hooks would observe.
fn eligible(i: &Interp) -> bool {
    i.tier != Tier::Interp
        && i.promise_hooks.is_none()
        && !i.multi_realm()
        && i.depth + 1 < MAX_EVAL_DEPTH
        && i.pending_tail.is_none()
        && !super::jit_opstat_enabled()
        && !super::jit_callstat_enabled()
}

impl Chunk {
    /// Lower an immediate subscription to a primitive fulfillment into a
    /// single reaction job. Only the intermediate promise is unobservable.
    /// The result promise, job order, thrown errors and thenable assimilation
    /// all use the ordinary machinery. Never evaluate getters on a miss.
    pub(crate) fn try_resolved_then(
        &self,
        i: &mut Interp,
        env: &crate::interpreter::Env,
        args: &[Value],
    ) -> Option<Value> {
        let [Op::LoadName(name, cache), Op::GetMethod(resolve, _), rest @ ..] = &self.ops[..]
        else {
            return None;
        };
        if &*self.names[*resolve as usize] != "resolve"
            || !eligible(i)
            || i.execution_control.is_some()
            || !self.jit_no_activation()
            || self.rest_slot.is_some()
            || self.arguments_slot.is_some()
        {
            return None;
        }
        let (input, rest) = match rest {
            [Op::CallWithThis(0, _), rest @ ..] => (None, rest),
            [op, Op::CallWithThis(1, _), rest @ ..] => (Some(op), rest),
            _ => return None,
        };
        let [Op::GetMethod(then, _), handler, Op::CallWithThis(1, _), tail @ ..] = rest else {
            return None;
        };
        if &*self.names[*then as usize] != "then" {
            return None;
        }
        let returns = match tail {
            [Op::Return, Op::ReturnUndef] => true,
            [Op::Pop, Op::ReturnUndef] => false,
            _ => return None,
        };
        let read = |op: &Op| match *op {
            Op::Undef => Some(Value::Undefined),
            Op::Const(k) => Some(self.consts[k as usize].clone()),
            Op::LoadLocal(k) if (k as usize) < self.n_params => {
                Some(args.get(k as usize).cloned().unwrap_or(Value::Undefined))
            }
            Op::LoadName(n, c) => self
                .name_ic_hit(i, env, c)
                .or_else(|| self.name_ic_fill(i, env, n, c)),
            _ => None,
        };
        let ctor = read(&Op::LoadName(*name, *cache))?;
        let proto = crate::builtins::promise::resolved_then_prototype(i, &ctor)?;
        let value = match input {
            Some(op) => read(op)?,
            None => Value::Undefined,
        };
        if matches!(value, Value::Obj(_) | Value::Empty) {
            return None;
        }
        let on_f = read(handler)?;
        if !i.try_batch_calls(2) {
            return None;
        }
        let result = Interp::promise_with_proto(Some(proto));
        i.microtasks.push_back(
            Reaction::Then {
                on_f,
                on_r: Value::Undefined,
                result: result.clone(),
            }
            .job(value, true),
        );
        Some(if returns { result } else { Value::Undefined })
    }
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

/// Recognize a loop whose only effect is replacing a local promise with
/// its next link. A deferred iterator proves that values/next are intrinsic.
/// No intermediate promise escapes, and each captured operand is a number.
pub(super) fn chain_loop(
    i: &mut Interp,
    chunk: &Chunk,
    pc: usize,
    slots: &mut [Value],
    iter: u16,
    next: u16,
) -> Option<usize> {
    if !matches!(slots[iter as usize], Value::Num(0.0)) {
        return None;
    }
    let [Op::JumpIfFalse(exit), Op::StoreLocal(item), Op::PushHandler(_), Op::LoadLocal(chain), Op::GetMethod(name, _), Op::MakeLoopClosure(f, _, capture), Op::CallWithThis(1, _), Op::StoreLocal(dest), Op::PopHandler, Op::Jump(head), Op::IterAbortL(close), Op::Pop, ..] =
        chunk.ops.get(pc..)?
    else {
        return None;
    };
    if *head as usize != pc - 1
        || *exit as usize != pc + 11
        || *close != iter
        || chain != dest
        || item != capture
        || item == chain
        || &*chunk.names[*name as usize] != "then"
        || !eligible(i)
    {
        return None;
    }
    let func = &chunk.funcs[*f as usize];
    if func.is_async {
        return None;
    }
    let mut captured = false;
    let mut arithmetic = Arithmetic::parse(func, |name| {
        captured = &*chunk.slot_names[*item as usize] == name;
        captured.then_some(0.0)
    })?;
    let source = &slots[*chain as usize];
    let mut value = {
        let b = source.as_obj()?.try_borrow().ok()?;
        let Exotic::Promise(state) = &b.exotic else {
            return None;
        };
        if state.status != 1 {
            return None;
        }
        state.value.as_num_opt()?
    };
    if !crate::builtins::promise::default_then(i, source) {
        return None;
    }
    let array = slots[next as usize].as_obj()?;
    let len = super::array_destructure::array_length(array)?;
    if !(8..=4096).contains(&len) {
        return None;
    }
    // Fold in JS evaluation order. Only the final settlement is visible,
    // and it must wait for every link's position in the microtask queue.
    let mut last = 0.0;
    {
        let b = array.try_borrow().ok()?;
        if !b.props.eager_storage()
            || !b.props.all_indexed_data(len, |_, p| {
                let Value::Num(n) = p.value() else {
                    return false;
                };
                last = n;
                if captured {
                    arithmetic.other = n;
                }
                value = arithmetic.apply(value);
                true
            })
        {
            return None;
        }
    }
    if !i.try_batch_calls(2 * len as u32) {
        return None;
    }
    let result = i.new_promise();
    let job = crate::interpreter::Job {
        handler: crate::interpreter::JobHandler::NumericChain(len as u32),
        result: result.clone(),
        value: Value::Num(value),
        fulfilled: true,
    };
    i.microtasks.push_back(job.in_context(&i.async_context));
    slots[*chain as usize] = result;
    slots[*item as usize] = Value::Num(last);
    slots[iter as usize] = Value::Num(len as f64);
    slots[next as usize] = Value::Undefined;
    Some(*exit as usize + 1)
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
    let values = mapped_numbers(i, cb, src, len)?;
    let out = result.as_obj()?;
    out.borrow_mut().props.reserve_dense_exact(len, false);
    for value in values {
        if let Err(e) = i.gc_check_amortized() {
            return Some(Err(e));
        }
        let promise = i.new_promise();
        i.resolve_promise(&promise, Value::Num(value));
        out.borrow_mut().props.push_dense(Property::plain(promise));
    }
    Some(Ok(result.clone()))
}

fn mapped_numbers(
    i: &Interp,
    cb: &Value,
    src: &Gc,
    len: usize,
) -> Option<impl ExactSizeIterator<Item = f64>> {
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
    Some(input.into_iter().map(move |n| arithmetic.apply(n)))
}

/// The map result goes straight to the outer call. Neither the intermediate
/// array nor its promises can escape when all protocol lookups are intrinsic.
/// Both method expressions have already run, so inspect the actual callees.
#[cfg(lumen_jit)]
pub(super) fn map_all(i: &mut Interp, stack: &[Value]) -> Option<Value> {
    use crate::builtins::promise;
    use std::rc::Rc;
    let [.., ctor, all, source, map, cb] = stack else {
        return None;
    };
    if !Rc::ptr_eq(map.as_obj()?, i.extra_protos.get("%ArrayMap%")?)
        || !promise::can_collect_mapped(i, ctor, all)
    {
        return None;
    }
    let src = source.as_obj()?;
    if !i.ordinary_get_ptr(Rc::as_ptr(src) as usize)
        || !Rc::ptr_eq(src.try_borrow().ok()?.proto.as_ref()?, &i.array_proto)
    {
        return None;
    }
    let len = super::array_destructure::array_length(src)?;
    super::array_fold::default_species(i, src)?;
    super::array_destructure::literal_iterator(i)?;
    let values = mapped_numbers(i, cb, src, len)?;
    if !i.try_batch_calls(len as u32 + 2) {
        return None;
    }
    let result = i.new_promise();
    // These fulfillments occupy consecutive positions in the queue. Keep
    // just their numbers until the host steps them or drains the queue.
    let values: Vec<_> = values.collect();
    let job = crate::interpreter::Job {
        handler: crate::interpreter::JobHandler::CollectNumbers(Box::new(values.into_iter())),
        result: result.clone(),
        value: i.make_array(Vec::new()),
        fulfilled: true,
    };
    i.microtasks.push_back(job.in_context(&i.async_context));
    #[cfg(test)]
    FUSED.with(|hits| hits.set(hits.get() + 1));
    Some(result)
}

#[cfg(all(test, lumen_jit))]
thread_local! { static FUSED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{interpreter::JobHandler, Completion, Engine};

    #[test]
    fn resolved_subscriptions_preserve_handlers_species_and_order() {
        for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
            let mut e = Engine::new();
            e.set_tier(tier);
            e.set_tier_threshold(0);
            let result = e
                .eval(
                    r#"
                var log = [];
                function subscribe(x, f) { return Promise.resolve(x).then(f); }
                function record(x) { log.push(x); return x + 1; }
                const a = subscribe(1, record);
                const b = subscribe(2, record);
                if (a === b) throw Error("reused dependent promise");
                a.then(record);
                subscribe(4, () => { throw "failure"; }).catch(record);
                const old = Promise.resolve;
                Object.defineProperty(Promise, "resolve", {
                    configurable: true, get() { log.push("lookup"); return old; }
                });
                subscribe(5, record);
                Object.defineProperty(Promise, "resolve", { value: old });
                Object.defineProperty(Promise, Symbol.species, {
                    configurable: true, get() { log.push("species"); return Promise; }
                });
                subscribe(6, record);
                delete Promise[Symbol.species];
                subscribe({then(resolve) { resolve(7); }}, record);
                log.push("sync");
            "#,
                    false,
                )
                .unwrap();
            assert!(matches!(result, Completion::Value(_)));
            e.interp.drain_microtasks();
            assert!(
                matches!(e.eval("log.join()", false).unwrap(), Completion::Value(v)
                if v == "lookup,species,sync,1,2,5,6,2,failure,7")
            );
        }
    }

    #[cfg(lumen_jit)]
    #[test]
    fn mapped_all_queues_separate_jobs_and_resolves_after_the_last() {
        let mut e = Engine::new();
        e.set_tier(Tier::Bytecode);
        e.set_tier_threshold(0);
        let script = crate::parser::parse_script(
            r#"
            var log = [];
            async function f(offset) {
                const a = [1,2,3,4,5,6,7,8];
                const values = await Promise.all(a.map(async x => x + offset));
                log.push(values.reduce((a,b) => a+b, 0));
            }
            f(2);
            Object.defineProperty(Array.prototype, 'then', {
                get() { log.push(this.join('/')); return undefined; }
            });
            Promise.resolve().then(() => log.push("tick"));
        "#,
            false,
        )
        .unwrap_or_else(|e| panic!("{}", e.message));
        FUSED.set(0);
        assert!(e.interp.run_program(&script).is_ok());
        if std::env::var_os("LUMEN_NO_ARRAY_DESTRUCTURE").is_none() {
            assert_eq!(FUSED.get(), 1);
        }
        for index in 0..8 {
            let job = e.interp.microtasks.pop_front().unwrap();
            if FUSED.get() == 1 {
                let JobHandler::CollectNumbers(remaining) = &job.handler else {
                    panic!("unexpected interleaving")
                };
                assert_eq!(remaining.len(), 8 - index);
                assert_eq!(
                    super::super::array_destructure::array_length(job.value.as_obj().unwrap()),
                    Some(index)
                );
            }
            e.interp.gc_collect();
            e.interp.run_job(job, false);
        }
        assert_eq!(e.interp.microtasks.len(), 2);
        e.interp.drain_microtasks();
        assert!(
            matches!(e.eval("log.join(',')", false).unwrap(), Completion::Value(v) if v == "3/4/5/6/7/8/9/10,tick,52")
        );
    }

    #[test]
    fn mapped_all_preserves_observable_intermediate_promises() {
        for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
            let mut e = Engine::new();
            e.set_tier(tier);
            e.set_tier_threshold(0);
            e.eval(r#"
                var log = [], a = [1,2,3,4,5,6,7,8];
                async function collect() {
                    return await Promise.all(a.map(async x => x * 2));
                }
                async function exercise() {
                    await collect();
                    const resolve = Promise.resolve;
                    const seen = [];
                    Promise.resolve = function(p) { seen.push(p); return resolve.call(this,p); };
                    await collect();
                    log.push(seen.length, seen[0] !== seen[1], seen[0] instanceof Promise);
                    Promise.resolve = resolve;
                    const iter = Array.prototype[Symbol.iterator];
                    Array.prototype[Symbol.iterator] = function() {
                        log.push(this[1] instanceof Promise);
                        return iter.call(this);
                    };
                    await collect();
                    Array.prototype[Symbol.iterator] = iter;
                    a.constructor = { get [Symbol.species]() { log.push('species'); return Array; } };
                    await collect();
                    delete a.constructor;
                    Object.defineProperty(a, 5, { get() { log.push('get'); a[7] = 12; return 6; } });
                    log.push((await collect())[7]);
                }
                exercise();
            "#, false).unwrap();
            assert!(
                matches!(e.eval("log.join(',')", false).unwrap(), Completion::Value(v) if v == "8,true,true,true,species,get,24")
            );
        }
    }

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
    fn numeric_chains_yield_to_each_other_at_every_link() {
        let mut e = Engine::new();
        e.set_tier(Tier::Bytecode);
        e.set_tier_threshold(0);
        let script = crate::parser::parse_script(
            r#"
            var log = [], numbers = [1,2,3,4,5,6,7,8];
            async function chain(seed) {
                let p = Promise.resolve(seed);
                for (const n of numbers) p = p.then(x => n - x);
                log.push(await p);
            }
            chain(3);
            chain(7);
            numbers[2] = 900;
            Promise.resolve().then(() => log.push('tick'));
            "#,
            false,
        )
        .unwrap_or_else(|e| panic!("{}", e.message));
        assert!(e.interp.run_program(&script).is_ok());
        for remaining in (1..=8).rev() {
            for expected in [7.0, 11.0] {
                let job = e.interp.microtasks.pop_front().unwrap();
                if std::env::var_os("LUMEN_NO_ARRAY_ITERATOR_STEP").is_none() {
                    assert!(matches!(job.handler, JobHandler::NumericChain(n) if n == remaining));
                    assert_eq!(job.value.as_num_opt(), Some(expected));
                }
                e.interp.gc_collect();
                e.interp.run_job(job, false);
            }
            if remaining == 8 {
                let tick = e.interp.microtasks.pop_front().unwrap();
                e.interp.run_job(tick, true);
            }
        }
        e.interp.drain_microtasks();
        assert!(
            matches!(e.eval("log.join(',')", false).unwrap(), Completion::Value(v) if v == "tick,7,11")
        );
    }

    #[test]
    fn numeric_chain_guard_misses_preserve_iteration_and_rejections() {
        for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
            let mut e = Engine::new();
            e.set_tier(tier);
            e.set_tier_threshold(0);
            e.eval(r#"
                var log = [];
                async function chain(p, a) {
                    for (const n of a) p = p.then(x => x + n);
                    return await p;
                }
                async function exercise() {
                    const a = [1,2,3,4,5,6,7,8];
                    const p = Promise.resolve(1);
                    p.constructor = {get [Symbol.species]() { log.push('species'); return Promise; }};
                    log.push(await chain(p, a));
                    try { await chain(Promise.reject('bad'), a); } catch (e) { log.push(e); }
                    const pending = Promise.withResolvers();
                    const result = chain(pending.promise, a);
                    pending.resolve('x');
                    log.push(await result);
                    Object.defineProperty(a, 6, {get() { log.push('get'); a[7] = 10; return 7; }});
                    log.push(await chain(Promise.resolve(0), a));
                    a[Symbol.iterator] = function*() { yield 100; yield 200; };
                    log.push(await chain(Promise.resolve(1), a));
                }
                exercise();
            "#, false).unwrap();
            assert!(matches!(e.eval("log.join(',')", false).unwrap(),
                Completion::Value(v) if v == "species,37,bad,x12345678,get,38,301"));
        }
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
