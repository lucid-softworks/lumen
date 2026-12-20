//! Search only through own data properties. An unresolved index always
//! returns to the builtin, which knows whether to skip holes or visit them.
use crate::bytecode::{Op, Tier};
use crate::{
    interpreter::{Interp, MAX_ARRAY_OP_LEN},
    value::{Callable, Gc, Value},
};
use std::rc::Rc;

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
