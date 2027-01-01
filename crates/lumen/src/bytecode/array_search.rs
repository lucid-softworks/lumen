//! Search only through own data properties. An unresolved index always
//! returns to the builtin, which knows whether to skip holes or visit them.
use crate::bytecode::{Op, Tier};
use crate::{
    interpreter::{Interp, MAX_ARRAY_OP_LEN},
    value::{Callable, Gc, Value},
};
use std::rc::Rc;

/// Scan the dense numeric mirror without unpacking a Property for every read.
/// The block comparison is independent across lanes. Resolve the first match
/// in source order only in the block that contains it.
#[cfg(lumen_jit)]
pub(crate) fn position(data: &[f64], key: f64) -> Option<usize> {
    let mut chunks = data.chunks_exact(8);
    for (block, chunk) in chunks.by_ref().enumerate() {
        let mut found = false;
        for &n in chunk {
            found |= n == key;
        }
        if found {
            return chunk.iter().position(|&n| n == key).map(|k| block * 8 + k);
        }
    }
    let tail = chunks.remainder();
    tail.iter()
        .position(|&n| n == key)
        .map(|k| data.len() - tail.len() + k)
}

#[cfg(lumen_jit)]
pub(crate) fn numeric_index(
    o: &Gc,
    target: &Value,
    from: usize,
    len: usize,
    includes: bool,
) -> Option<Option<usize>> {
    let key = target.as_num_opt()?;
    let b = o.try_borrow().ok()?;
    let data = b.props.numeric_prefix(len)?.get(from..)?;
    let index = if includes && key.is_nan() {
        data.iter().position(|n| n.is_nan())
    } else {
        position(data, key)
    };
    Some(index.map(|k| k + from))
}

// A unary arrow comparing its argument to a constant or lexical binding
// cannot observe dispatch. Reject globals (possibly accessors), imports,
// with-environments and uninitialized bindings. Never cache a closure value
// across searches, even when the same bytecode is shared.
fn comparison(i: &Interp, cb: &Value) -> Option<(Value, bool)> {
    let obj = cb.as_obj()?.borrow();
    let Callable::User(user) = &obj.call else {
        return None;
    };
    let chunk = user.func.code.get()?.as_ref()?;
    let [a, b, op, Op::Return, Op::ReturnUndef] = chunk.ops.as_slice() else {
        return None;
    };
    let equal = match op {
        Op::StrictEq => true,
        Op::StrictNotEq => false,
        _ => return None,
    };
    let other = match (a, b) {
        (Op::LoadLocal(0), other) | (other, Op::LoadLocal(0)) => other,
        _ => return None,
    };
    let target = match *other {
        Op::Const(k) => chunk.consts[k as usize].clone(),
        Op::LoadName(n, _) => {
            let name = &chunk.names[n as usize];
            let mut env = user.env.clone();
            loop {
                let parent = {
                    let s = env.try_borrow().ok()?;
                    if s.under_with || Rc::ptr_eq(&env, &i.global_env) {
                        return None;
                    }
                    if let Some(binding) = s.vars.get(name) {
                        if !binding.initialized || binding.import_ref.is_some() {
                            return None;
                        }
                        break binding.value.clone();
                    }
                    s.parent.clone()?
                };
                env = parent;
            }
        }
        _ => return None,
    };
    Some((target, equal))
}

// Caller has proved a unary arrow and ordinary array. Speculate only up to
// the first decisive element. A miss has executed no JS and can restart.
pub(crate) fn search(
    i: &mut Interp,
    o: &Gc,
    cb: &Value,
    len: usize,
    reverse: bool,
    every: bool,
) -> Option<Option<(usize, Value)>> {
    if i.tier == Tier::Interp
        || len > MAX_ARRAY_OP_LEN
        || i.multi_realm()
        || crate::bytecode::jit_opstat_enabled()
        || crate::bytecode::jit_callstat_enabled()
    {
        return None;
    }
    let (target, equal) = comparison(i, cb)?;
    #[cfg(test)]
    HITS.with(|n| n.set(n.get() + 1));
    let array = o.try_borrow().ok()?;
    if !array.props.eager_storage() {
        return None;
    }
    #[cfg(lumen_jit)]
    if !reverse && equal != every {
        if let (Value::Num(key), Some(data)) = (&target, array.props.numeric_prefix(len)) {
            let hit = position(data, *key);
            return i
                .try_batch_calls(hit.map_or(len, |k| k + 1) as u32)
                .then(|| hit.map(|k| (k, Value::Num(data[k]))));
        }
    }
    for step in 0..len {
        let k = if reverse { len - 1 - step } else { step };
        let p = array.props.get_index(k as u32)?;
        if p.accessor() {
            return None;
        }
        let value = p.value();
        if (i.strict_equals(&value, &target) == equal) != every {
            return i
                .try_batch_calls((step + 1) as u32)
                .then_some(Some((k, value)));
        }
    }
    i.try_batch_calls(len as u32).then_some(None)
}

#[cfg(test)]
thread_local! { static HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

#[test]
fn unary_comparisons_use_live_bindings_and_stop_before_getters() {
    use crate::{Completion, Engine};
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    engine.set_tier_threshold(0);
    HITS.with(|n| n.set(0));
    let result = engine
        .eval(
            r#"
        function check() {
            const a = [1, 2, 3, 2, NaN];
            let key = 2;
            const eq = x => x === key;
            const ne = x => key !== x;
            for (let k = 0; k < 20; ++k) {
                key = k % 3 + 1;
                if (!a.some(eq) || a.every(ne) || a.find(eq) !== key ||
                    a.findLastIndex(eq) !== (key === 2 ? 3 : key - 1)) throw 1;
            }
            key = NaN;
            if (a.some(eq) || !a.every(ne) || !a.includes(key)) throw 2;
            key = 2;
            Object.defineProperty(a, 2, {get(){throw 3}});
            return a.findIndex(eq);
        }
        check()
    "#,
            false,
        )
        .unwrap();
    assert!(matches!(result, Completion::Value(ref v) if v == "1"));
    assert!(HITS.with(|n| n.get()) > 30);
}

#[cfg(lumen_jit)]
#[test]
fn numeric_search_preserves_first_match_offsets_and_equality() {
    use crate::{Completion, Engine};
    for len in 0..40 {
        let mut data = vec![f64::NAN; len];
        for k in (0..len).rev() {
            data[k] = -0.0;
            assert_eq!(position(&data, 0.0), Some(k));
            assert_eq!(position(&data, f64::NAN), None);
        }
    }
    let mut e = Engine::new();
    e.set_tier(Tier::Jit);
    e.set_tier_threshold(0);
    let result = e
        .eval(
            r#"
        const a = Array.from({length: 40}, (_,j) => j%9);
        a[10] = NaN;
        a[12] = -0;
        if (!a.includes(NaN, 7) || a.includes(NaN, 11) || a.indexOf(NaN) !== -1) throw 1;
        if (a.indexOf(0, 11) !== 12 || a.indexOf(0, -10) !== 36) throw 2;
        if (!Object.is(a.find(x=>x===0), 0)) throw 3;
        let reads = 0;
        const from = {valueOf() {
            Object.defineProperty(a, 4, {get(){++reads;return 99}});
            return 2;
        }};
        if (a.indexOf(99, from) !== 4 || !a.includes(99) || reads !== 2) throw 4;
        'ok'
    "#,
            false,
        )
        .unwrap();
    assert!(matches!(result, Completion::Value(v) if v == "ok"));
}
