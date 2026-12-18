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

/// Only own data elements on ordinary arrays may bypass ToPropertyKey and
/// prototype lookup. A hole or accessor must take the normal path.
#[inline]
fn element(c: &Interp, array: &Value, index: u32) -> Option<Value> {
    let obj = array.as_obj()?;
    if !c.ordinary_get_ptr(Rc::as_ptr(obj) as usize) {
        return None;
    }
    let b = obj.try_borrow().ok()?;
    if !b.ic_plain.get() || !matches!(b.exotic, Exotic::Array) {
        return None;
    }
    let p = b.props.get_index(index)?;
    (!p.accessor()).then(|| p.value())
}

pub fn load_index(c: &mut Interp, base: &Value, index: Value) -> super::Js {
    if let Value::Num(n) = index {
        let i = n as u32;
        if n == i as f64 && i != u32::MAX {
            if let Some(v) = element(c, base, i) {
                return Ok(v);
            }
        }
    }
    let key = super::key(c, index)?;
    c.member_get(base, &key)
}

/// Resolve an indexed call without invoking any user code. The receiver
/// and method have the same guards as an ordinary inlined call.
pub fn indexed_target(
    c: &mut Interp,
    array: &Value,
    index: u32,
    name: &'static str,
    code: &crate::snapshot::aot::Code,
) -> Option<(usize, Value)> {
    let receiver = element(c, array, index)?;
    let site = site(c, name);
    let fun = c.try_ic_get(receiver.as_obj()?, &site.key, &site.ways[0])?;
    Some((inline_target(c, &receiver, &fun, code)?, receiver))
}

pub fn batch_calls(c: &mut Interp, count: u32) -> bool {
    c.try_batch_calls(count)
}

pub fn linked_get(c: &mut Interp, base: Value, name: &'static str) -> Completion {
    if c.short_circuit {
        return Ok(Value::Undefined);
    }
    load_prop(c, &base, name)
}

// Identify the actual linked body, never a method by name or by shape alone.
// The entry is a reference into the static table. Validate membership before
// using its index, including when another linked program supplied the callee.
#[inline]
pub fn inline_target(
    c: &Interp,
    receiver: &Value,
    fun: &Value,
    code: &crate::snapshot::aot::Code,
) -> Option<usize> {
    use crate::value::Callable;
    if c.multi_realm() || c.depth >= crate::interpreter::MAX_EVAL_DEPTH {
        return None;
    }
    let obj = receiver.as_obj()?.try_borrow().ok()?;
    if !obj.ic_plain.get() || !matches!(obj.exotic, Exotic::None) {
        return None;
    }
    let callee = fun.as_obj()?;
    let ptr = Rc::as_ptr(callee) as usize;
    if c.class_info.contains_key(&ptr) || !c.ordinary_get_ptr(ptr) {
        return None;
    }
    let b = callee.try_borrow().ok()?;
    let Callable::User(user) = &b.call else {
        return None;
    };
    let entry = user.func.body.native?;
    let offset = std::ptr::from_ref(entry)
        .addr()
        .checked_sub(code.bodies.as_ptr().addr())?;
    let id = offset / std::mem::size_of_val(entry);
    std::ptr::eq(code.bodies.get(id)?, entry).then_some(id)
}

/// The VM checks the live receiver and prototype shapes plus the descriptor.
/// Unlike load_prop, a cache miss here cannot call JS or trigger coercion.
#[inline]
pub fn inline_number(c: &mut Interp, receiver: &Value, name: &'static str) -> Option<f64> {
    let site = site(c, name);
    match c.try_ic_get(receiver.as_obj()?, &site.key, &site.ways[0])? {
        Value::Num(n) => Some(n),
        _ => None,
    }
}

#[inline]
pub fn linked_method(
    c: &mut Interp,
    x: &Expr,
    env: &Env,
    base: Value,
    name: &'static str,
    inline: impl FnOnce(&mut Interp, &Value, &Value, &[Value]) -> Option<Value>,
) -> Completion {
    let Expr::Call { callee, args, .. } = x else {
        unreachable!()
    };
    if c.short_circuit {
        return Ok(Value::Undefined);
    }
    let f = load_prop(c, &base, name)?;
    // Resolve the method before evaluating any arguments. Keep small
    // argument lists on the stack even when the caller needs a full scope.
    use crate::ast::ArrayElem::Item;
    let heap;
    let args: &[Value] = match &args[..] {
        [] => &[],
        [Item(a)] => &[c.eval(a, env)?],
        [Item(a), Item(b)] => &[c.eval(a, env)?, c.eval(b, env)?],
        [Item(a), Item(b), Item(d)] => &[c.eval(a, env)?, c.eval(b, env)?, c.eval(d, env)?],
        _ => {
            heap = c.eval_args(args, env)?;
            &heap
        }
    };
    if let Some(value) = inline(c, &base, &f, args) {
        c.gc_check_amortized()?;
        return Ok(value);
    }
    if !f.is_callable() {
        let desc = crate::eval::describe_callee(callee);
        return Err(c.throw("TypeError", format!("{desc} is not a function")));
    }
    c.call(f, base, args)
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
    let input = match args.first() {
        Some(Value::Num(n)) => Some(*n),
        _ if f.params.is_empty() => None,
        _ => return None,
    };
    apply_field(c, f, env, this, input.into_iter())
}

fn apply_field(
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

// Speculative reads must never invoke a getter, enter a with-object, or
// resolve an import. A miss restarts at the original statement or function.
pub fn indexed_binding(env: &Env, name: &str) -> Option<Value> {
    let mut scope = env.clone();
    loop {
        let parent = {
            let s = scope.try_borrow().ok()?;
            if s.under_with {
                return None;
            }
            if let Some(b) = s.vars.get(name) {
                return (b.initialized && b.import_ref.is_none()).then(|| b.value.clone());
            }
            s.parent.clone()?
        };
        scope = parent;
    }
}

// Check the iterator and current method on every loop entry. No user code
// runs between the guards and the final store. Keep the arithmetic ordered
// exactly as in repeated calls, including rounding and signed zero.
#[allow(unused_variables)]
pub fn field_loop(
    c: &Interp,
    env: &Env,
    source: &str,
    receiver: &str,
    method: &str,
    scalar: Option<&str>,
    argument: impl Fn(f64, f64) -> f64,
) -> Option<Value> {
    #[cfg(not(lumen_jit))]
    return None;
    #[cfg(lumen_jit)]
    {
        use crate::bytecode::array_destructure::{plain_lookup, PairReader};
        use crate::value::Callable;
        if c.multi_realm() || c.depth + 4 >= crate::interpreter::MAX_EVAL_DEPTH {
            return None;
        }
        let Value::Obj(array) = indexed_binding(env, source)? else {
            return None;
        };
        let this = indexed_binding(env, receiver)?;
        let obj = this.as_obj()?;
        if !c.ordinary_get_ptr(Rc::as_ptr(&array) as usize)
            || !c.ordinary_get_ptr(Rc::as_ptr(obj) as usize)
        {
            return None;
        }
        let k = match scalar {
            None => 0.0,
            Some(name) => {
                let Value::Num(k) = indexed_binding(env, name)? else {
                    return None;
                };
                k
            }
        };
        let Value::Obj(fun) = plain_lookup(obj, method)?? else {
            return None;
        };
        let fun = fun.try_borrow().ok()?;
        let Callable::User(user) = &fun.call else {
            return None;
        };
        if user.func.body.native.is_none() || user.func.params.len() != 1 {
            return None;
        }
        let array = array.try_borrow().ok()?;
        let data = PairReader::new(c)?.integers(&array)?;
        // Bound work between GC safepoints. Larger inputs retain lazy stepping.
        if data.is_empty() || data.len() > 65_536 {
            return None;
        }
        apply_field(
            c,
            &user.func,
            &user.env,
            &this,
            data.iter().map(|&x| argument(x, k)),
        )
    }
}
