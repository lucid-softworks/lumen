//! Execute numeric plans containing array searches against borrowed mirrors.
//! No stores reach JS until the complete loop has succeeded.
use super::*;
use crate::bytecode::{array_destructure, array_fold, array_search};

fn binding(env: &Env, name: &str, write: bool) -> Option<(Env, Value)> {
    let mut scope = env.clone();
    loop {
        let parent = {
            let b = scope.try_borrow().ok()?;
            if let Some(slot) = b.vars.get(name) {
                if !slot.initialized || slot.import_ref.is_some() || (write && !slot.mutable) {
                    return None;
                }
                return Some((scope.clone(), slot.value.clone()));
            }
            b.parent.clone()?
        };
        scope = parent;
    }
}

struct Input<'a> {
    data: &'a [f64],
    // No JS runs while the mirror is borrowed. Reuse the most recent
    // position even across different methods, but never across loop calls.
    last: Option<(f64, Option<usize>)>,
}

impl Input<'_> {
    fn query(&mut self, method: &str, key: f64, calls: &mut u32) -> f64 {
        *calls += 1;
        if method == "includes" && key.is_nan() {
            return self.data.iter().any(|x| x.is_nan()) as u8 as f64;
        }
        let hit = match self.last {
            Some((n, hit)) if n == key => hit,
            _ => {
                let hit = array_search::position(self.data, key);
                self.last = Some((key, hit));
                hit
            }
        };
        if !matches!(method, "indexOf" | "includes") {
            *calls += hit.map_or(self.data.len(), |k| k + 1) as u32;
        }
        match method {
            "find" => hit.map_or(f64::NAN, |k| self.data[k]),
            "indexOf" | "findIndex" => hit.map_or(-1., |k| k as f64),
            "every" => hit.is_none() as u8 as f64,
            "some" | "includes" => hit.is_some() as u8 as f64,
            _ => unreachable!(),
        }
    }
}

pub(super) fn run<'a>(
    i: &mut Interp,
    env: &Env,
    mut p: Plan<'a>,
    (a, b, inclusive): (usize, usize, bool),
    result: usize,
    update: &'a Expr,
) -> Option<Completion> {
    if i.short_circuit
        || i.depth + 4 >= MAX_EVAL_DEPTH
        || crate::bytecode::jit_opstat_enabled()
        || crate::bytecode::jit_callstat_enabled()
        || !i.ordinary_get_ptr(Rc::as_ptr(&i.array_proto) as usize)
    {
        return None;
    }
    let body_len = p.code.len();
    match update {
        Expr::Update { op, arg, .. } if matches!(&**arg, Expr::Ident(_)) => {
            let counter = p.input(arg)?;
            let delta = p.slot(match **op {
                "++" => 1.,
                "--" => -1.,
                _ => return None,
            });
            p.code.push((counter, Op::Add, counter, delta));
        }
        Expr::Assign { .. } => {
            p.assign(update)?;
        }
        _ => return None,
    }
    if let Err(e) = i.gc_check() {
        return Some(Err(e));
    }
    let mut writes = Vec::new();
    for &(name, slot) in &p.names {
        let write = p.code.iter().any(|c| c.0 == slot);
        let (scope, value) = binding(env, name, write)?;
        p.values[slot] = value.as_num_opt()?;
        // The initial let environment may have escaped in the initializer.
        // Per-iteration copies are private and never written back to it.
        if write && !Rc::ptr_eq(&scope, env) {
            writes.push((scope, name, slot));
        }
    }
    let mut arrays = Vec::new();
    for name in p.arrays {
        let (_, Value::Obj(obj)) = binding(env, name, false)? else {
            return None;
        };
        if !i.ordinary_get_ptr(Rc::as_ptr(&obj) as usize) {
            return None;
        }
        let len = array_destructure::array_length(&obj)?;
        arrays.push((obj, len));
    }
    let mut inputs = Vec::new();
    for (obj, len) in &arrays {
        let array = obj.try_borrow().ok()?;
        if !Rc::ptr_eq(array.proto.as_ref()?, &i.array_proto) {
            return None;
        }
        let data = std::cell::Ref::filter_map(array, |b| b.props.numeric_prefix(*len)).ok()?;
        inputs.push(data);
    }
    let mut work = p.code.len();
    for &(_, op, _, index) in &p.code {
        if let Op::Search(method) = op {
            array_fold::check_methods(i, &arrays[index].0.borrow(), &[method])?;
            work = work.checked_add(inputs[index].len())?;
        }
    }
    let mut views: Vec<_> = inputs
        .iter()
        .map(|data| Input { data, last: None })
        .collect();
    let v = &mut p.values;
    let mut completion = Value::Undefined;
    let mut calls = 0;
    // Bound speculative work between polls, including non-terminating loops.
    let mut budget = 1_048_576usize;
    while v[a] < v[b] || (inclusive && v[a] == v[b]) {
        budget = budget.checked_sub(work)?;
        for (pc, &(out, op, x, y)) in p.code.iter().enumerate() {
            if pc == body_len {
                completion = Value::Num(v[result]);
            }
            v[out] = match op {
                Op::Search(method) => views[y].query(method, v[x], &mut calls),
                _ => op.apply(v[x], v[y]),
            };
        }
    }
    if !i.try_batch_calls(calls) {
        return None;
    }
    for (scope, name, slot) in writes {
        scope
            .borrow_mut()
            .vars
            .get_mut(name)
            .expect("guarded binding")
            .value = Value::Num(v[slot]);
    }
    #[cfg(test)]
    HITS.set(HITS.get() + 1);
    Some(Ok(completion))
}

#[cfg(test)]
thread_local! { static HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }
#[cfg(test)]
mod tests {
    use super::HITS;
    use crate::{bytecode::Tier, Completion, Engine};
    fn eval(source: &str, tier: Tier) -> String {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        HITS.set(0);
        match engine
            .eval(source, false)
            .unwrap_or_else(|e| panic!("{}", e.message))
        {
            Completion::Value(v) => v,
            Completion::Throw { name, message } => panic!("{name}: {message}"),
        }
    }

    #[test]
    fn search_sums_follow_live_elements_and_method_replacements() {
        let source = r#"
        let a = Array.from({length: 24}, (_, j) => j % 7);
        function tally(start) {
            let n = -2;
            for (let k = start; k < 10; k += 3) {
                n += a.every(v => k !== v);
                n += a.findIndex(x => x === k);
                n += a.indexOf(k);
                n += a.some(v => k === v);
                n += a.includes(k);
            }
            return n;
        }
        function total(start) {
            let n = 0;
            for (let k = start; k < 5; k++) n += a.find(x => k === x);
            return n;
        }
        let log = [total(0), tally(1)];
        a[1] = 55;
        log.push(tally(1), total(-1), tally(0.5));
        a.some = cb => { log.push('own'); return cb(4); };
        log.push(tally(1));
        delete a.some;
        Object.defineProperty(a, 0, {get(){log.push('read');return 1}});
        log.push(total(0), tally(1));
        a = [1,,3];
        log.push(tally(1));
        a = Array.from({length: 24}, (_,j) => j);
        Array.prototype.find = cb => {log.push('proto');return cb(3) ? 12 : 0};
        log.push(total(0));
        log.join()
    "#;
        assert_eq!(eval(source, Tier::Interp), eval(source, Tier::Jit));
        assert!(HITS.get() >= 2, "search folds did not run");
    }

    #[test]
    fn search_sums_reject_shadowing_and_observable_callbacks() {
        let source = r#"
        let a = Array.from({length: 16}, (_,j) => j), seen = 0;
        function shadow(start) {
            let n = 0;
            for (let j = start; j < 5; ++j) n += a.some(j => j === j);
            return n;
        }
        function effect(start) {
            let n = 0;
            for (let j = start; j < 5; ++j) n += a.some(v => (++seen, v === j));
            return n;
        }
        [shadow(-1),effect(1),seen].join()
    "#;
        assert_eq!(eval(source, Tier::Interp), eval(source, Tier::Jit));
        assert_eq!(HITS.get(), 0);
    }

    #[test]
    fn searches_compose_with_other_numeric_operations() {
        let source = r#"
            const a = Array.from({length: 33}, (_,j) => j/2);
            const b = Array.from({length: 17}, (_,j) => j%5);
            function calculate(from, until, stride, offset) {
                let pos = 0, score = 3, key = 0, capture;
                for (let k = (capture = () => k, from); k >= until; k -= stride) {
                    key = k + offset;
                    pos = a.findIndex(v => v === key);
                    score = (score * 7 + pos) ^ b.some(x => k === x);
                    score -= a.includes(k) * b.indexOf(key);
                }
                return [pos,score,key,capture()].join();
            }
            [calculate(12,1,2,0.5), calculate(3,-2,1,0), calculate(1,2,1,0)].join()
        "#;
        assert_eq!(eval(source, Tier::Interp), eval(source, Tier::Jit));
        assert!(HITS.get() >= 2);
    }

    #[test]
    fn bare_predicate_and_missing_find_keep_their_types() {
        let source = r#"
            const a = Array.from({length: 20}, (_,j) => j);
            function types() {
                let ok = 0, absent = 0;
                for (let i=30; i<32; ++i) {
                    ok = a.some(x => x === i);
                    absent = a.find(x => x === i);
                }
                return typeof ok + ',' + typeof absent;
            }
            types()
        "#;
        assert_eq!(eval(source, Tier::Jit), "boolean,undefined");
    }
}
