use super::*;

// Simple strict methods on ordinary receivers can read or update an own
// field without constructing a parameter environment. The closure supplies
// the *current* private brand, even for repeated evaluations of one class.
// All guards precede the write. Accessors, coercions and missing brands take
// the full compiled body, preserving their effects and exceptions.
pub(crate) fn field_method(
    c: &Interp,
    f: &Function,
    env: &Env,
    this: &Value,
    args: &[Value],
) -> Option<Value> {
    let input = match args.first() {
        Some(Value::Num(n)) => Some(*n),
        _ if f.params.is_empty() => None,
        _ => return None,
    };
    apply_field(c, f, env, this, input.into_iter())
}

pub(crate) fn apply_field(
    c: &Interp,
    f: &Function,
    env: &Env,
    this: &Value,
    inputs: impl Iterator<Item = f64>,
) -> Option<Value> {
    if !f.is_method || !f.is_strict || f.is_async || f.is_generator || f.is_arrow {
        return None;
    }
    let Value::Obj(obj) = this else { return None };
    let (target, update) = match (&f.body[..], &f.params[..]) {
        ([Stmt::Return(Some(x))], []) => (x, None),
        ([Stmt::Expr(Expr::Assign { op, target, value })], [p])
            if p.default.is_none() && !p.rest =>
        {
            let (Pattern::Ident(param), Expr::Ident(rhs)) = (&p.pattern, &**value) else {
                return None;
            };
            if rhs.as_str() != param {
                return None;
            }
            (&**target, Some(**op))
        }
        _ => return None,
    };
    let Expr::Member {
        obj: base,
        prop,
        optional: false,
        ..
    } = target
    else {
        return None;
    };
    if !matches!(&**base, Expr::This) {
        return None;
    }
    let private;
    let name = if prop.starts_with('#') {
        let Value::Str(key) = c.peek_binding(prop, env)? else {
            return None;
        };
        private = key;
        if !Interp::is_private_key(&private) {
            return None;
        }
        &private
    } else {
        prop.as_ref()
    };
    let mut receiver = obj.try_borrow_mut().ok()?;
    if !receiver.ic_plain.get() || !matches!(receiver.exotic, Exotic::None) {
        return None;
    }
    let p = receiver.props.get_mut(name)?;
    if p.accessor() {
        return None;
    }
    let Some(op) = update else {
        return Some(p.value());
    };
    if !p.writable() {
        return None;
    }
    let Value::Num(old) = p.value() else {
        return None;
    };
    let value = match op {
        "+=" => inputs.fold(old, |acc, n| acc + n),
        "-=" => inputs.fold(old, |acc, n| acc - n),
        "*=" => inputs.fold(old, |acc, n| acc * n),
        "/=" => inputs.fold(old, |acc, n| acc / n),
        _ => return None,
    };
    p.set_value(Value::Num(value));
    Some(Value::Undefined)
}

// A strict forwarding method can skip both activations only if lookup and
// argument evaluation are effect-free and the target is itself a field method.
// Resolve the home object's *current* prototype and the target's own closure.
pub(super) fn forward_super(
    c: &mut Interp,
    f: &Function,
    env: &Env,
    this: &Value,
    args: &[Value],
) -> Option<Value> {
    if !f.is_strict || f.is_async || f.is_generator || f.is_arrow {
        return None;
    }
    let [param] = &f.params[..] else { return None };
    let Pattern::Ident(name) = &param.pattern else {
        return None;
    };
    if param.rest || param.default.is_some() {
        return None;
    }
    let [Stmt::Expr(Expr::Call {
        callee,
        args: actual,
        optional: false,
    })] = &f.body[..]
    else {
        return None;
    };
    let Expr::Member {
        obj,
        prop,
        optional: false,
        ..
    } = &**callee
    else {
        return None;
    };
    if !matches!(**obj, Expr::Super) {
        return None;
    }
    let [ArrayElem::Item(expr)] = &actual[..] else {
        return None;
    };
    let input = args.first()?.as_num_opt()?;
    let scalar = |e: &Expr| match e {
        Expr::Ident(id) if id.as_str() == name => Some(input),
        Expr::Num(n) => Some(*n),
        _ => None,
    };
    let value = match expr {
        Expr::Binary { op, left, right } => {
            let (a, b) = (scalar(left)?, scalar(right)?);
            match **op {
                "+" => a + b,
                "-" => a - b,
                "*" => a * b,
                "/" => a / b,
                _ => return None,
            }
        }
        _ => scalar(expr)?,
    };
    let Value::Obj(home) = c.peek_binding("%homeobject%", env)? else {
        return None;
    };
    let proto = home.try_borrow().ok()?.proto.clone()?;
    let Value::Obj(target) = crate::bytecode::array_destructure::plain_lookup(&proto, prop)??
    else {
        return None;
    };
    let ptr = Rc::as_ptr(&target) as usize;
    if !c.ordinary_get_ptr(ptr) || c.class_info.contains_key(&ptr) {
        return None;
    }
    let target = target.try_borrow().ok()?;
    let Callable::User(user) = &target.call else {
        return None;
    };
    if user.func.params.len() != 1 || user.env.borrow().under_with || !c.try_batch_calls(1) {
        return None;
    }
    let result = apply_field(c, &user.func, &user.env, this, std::iter::once(value))?;
    #[cfg(test)]
    HITS.with(|n| n.set(n.get() + 1));
    Some(result)
}

#[cfg(test)]
thread_local! { static HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

#[test]
fn inherited_updates_recheck_home_target_and_private_brand() {
    use crate::{bytecode::Tier, Completion, Engine};
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    engine.set_tier_threshold(0);
    HITS.with(|n| n.set(0));
    let result = engine.eval(r#"
        function make() {
            class Base {
                #n = 1;
                bump(v) { this.#n += v }
                read() { return this.#n }
            }
            return class extends Base { bump(v) { super.bump(v * 2) } }
        }
        let C = make(), D = make(), a = new C(), b = new D();
        for (let j=0; j<30; j++) { a.bump(2); b.bump(3); }
        try { C.prototype.bump.call(b, 4); throw 1 } catch(e) { if (!(e instanceof TypeError)) throw e }
        const read = a.read;
        let calls = 0;
        Object.setPrototypeOf(C.prototype, {get bump() {
            calls++; return function(x){ this.last = x }
        }});
        a.bump({valueOf(){ calls++; return 7 }});
        a.bump(8);
        [read.call(a),b.read(),a.last,calls].join()
    "#, false).unwrap();
    assert!(matches!(result, Completion::Value(ref v) if v == "121,181,16,3"));
    assert!(HITS.with(|n| n.get()) > 30);
}
