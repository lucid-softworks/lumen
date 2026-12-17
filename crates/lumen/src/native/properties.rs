//! Named accesses use the VM's polymorphic shape checks. Keep the name and
//! the complete group of cache ways alive for the lifetime of this realm.
use crate::ast::{Expr, Function, Pattern, Stmt};
use crate::bytecode::{IcState, PROP_IC_WAYS};
use crate::interpreter::{Abrupt, Completion, Env, Interp};
use crate::value::{Exotic, Value};
use std::cell::Cell;
use std::rc::Rc;

pub(crate) struct Site {
    key: Rc<str>,
    ways: [Cell<IcState>; PROP_IC_WAYS],
}

fn site(c: &mut Interp, name: &'static str) -> Rc<Site> {
    c.native_properties
        .entry(name)
        .or_insert_with(|| {
            Rc::new(Site {
                key: Rc::from(name),
                ways: std::array::from_fn(|_| Cell::new(IcState::EMPTY)),
            })
        })
        .clone()
}

pub fn load_prop(c: &mut Interp, base: &Value, name: &'static str) -> Completion {
    let site = site(c, name);
    c.get_prop_ic(base, &site.key, &site.ways[0])
}

pub fn store_prop(
    c: &mut Interp,
    base: &Value,
    name: &'static str,
    value: Value,
) -> Result<(), Abrupt> {
    let site = site(c, name);
    c.set_prop_ic(base, &site.key, value, &site.ways[0])
}

pub fn linked_get(c: &mut Interp, base: Value, name: &'static str) -> Completion {
    if c.short_circuit {
        return Ok(Value::Undefined);
    }
    load_prop(c, &base, name)
}

pub fn linked_method(
    c: &mut Interp,
    x: &Expr,
    env: &Env,
    base: Value,
    name: &'static str,
) -> Completion {
    let Expr::Call { callee, args, .. } = x else {
        unreachable!()
    };
    if c.short_circuit {
        return Ok(Value::Undefined);
    }
    let f = load_prop(c, &base, name)?;
    let args = c.eval_args(args, env)?;
    if !f.is_callable() {
        let desc = crate::eval::describe_callee(callee);
        return Err(c.throw("TypeError", format!("{desc} is not a function")));
    }
    c.call(f, base, &args)
}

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
    if !f.is_method || !f.is_strict || f.is_async || f.is_generator || f.is_arrow {
        return None;
    }
    let Value::Obj(obj) = this else { return None };
    let (target, update) = match (&f.body[..], &f.params[..]) {
        ([Stmt::Return(Some(x))], []) => (x, None),
        ([Stmt::Expr(Expr::Assign { op, target, value })], [p])
            if p.default.is_none() && !p.rest =>
        {
            let (Pattern::Ident(param), Expr::Ident(rhs), Some(Value::Num(n))) =
                (&p.pattern, &**value, args.first())
            else {
                return None;
            };
            if rhs.as_str() != param {
                return None;
            }
            (&**target, Some((**op, *n)))
        }
        _ => return None,
    };
    let Expr::Member {
        obj: base,
        prop,
        optional: false,
    } = target
    else {
        return None;
    };
    if !matches!(&**base, Expr::This) {
        return None;
    }
    let private;
    let name = if prop.starts_with('#') {
        private = c.resolve_private(prop, env);
        if !Interp::is_private_key(&private) {
            return None;
        }
        private.as_str()
    } else {
        prop.as_ref()
    };
    let mut receiver = obj.borrow_mut();
    if !receiver.ic_plain.get() || !matches!(receiver.exotic, Exotic::None) {
        return None;
    }
    let p = receiver.props.get_mut(name)?;
    if p.accessor() {
        return None;
    }
    let Some((op, n)) = update else {
        return Some(p.value());
    };
    if !p.writable() {
        return None;
    }
    let Value::Num(old) = p.value() else {
        return None;
    };
    let value = match op {
        "+=" => old + n,
        "-=" => old - n,
        "*=" => old * n,
        "/=" => old / n,
        _ => return None,
    };
    p.set_value(Value::Num(value));
    Some(Value::Undefined)
}
