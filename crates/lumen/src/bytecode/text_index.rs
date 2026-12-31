//! Scalar replacement of transient text indexes in counted reductions.
//! Only host-created, side-effect-free string constructors and lookups
//! qualify. The final iteration runs normally to materialize the local.
use super::{Chunk, Interp, Op, UpdKind, Value};
use crate::value::{Object, Property};
use std::{
    cell::RefCell,
    rc::{Rc, Weak},
};

// Outer None requests ordinary parsing, inner None denotes a missing key.
type Lookup = for<'a> fn(&'a str, &str) -> Option<Option<&'a str>>;
struct TextIndex {
    constructor: Weak<RefCell<Object>>,
    get: Weak<RefCell<Object>>,
    lookup: Lookup,
}

impl Interp {
    /// Build a host class for an immutable text source with a mutable
    /// per-instance state. The supplied lookup must be pure for string
    /// arguments. Return None to use the prototype's ordinary slow path.
    pub fn make_text_index(
        &mut self,
        name: &'static str,
        proto: &Value,
        lookup: Lookup,
    ) -> Result<Value, Value> {
        let Some(p) = proto.as_obj() else {
            return Err(self.make_error("TypeError", "Expected a prototype"));
        };
        let ctor = self.new_native_fn(
            name,
            1,
            Rc::new(move |i, _, args| {
                if !i.constructing {
                    return Err(i.make_error("TypeError", format!("{name} requires new")));
                }
                let proto = i.member_get(&i.new_target.clone(), "prototype")?;
                let obj = Object::new(
                    proto
                        .as_obj()
                        .cloned()
                        .or_else(|| Some(i.object_proto.clone())),
                );
                let state = Object::new(None);
                let input = args.first().cloned().unwrap_or_default();
                state
                    .borrow_mut()
                    .props
                    .insert("source", Property::data(input.clone(), true, true, true));
                obj.borrow_mut().props.insert(
                    "_state",
                    Property::data(Value::Obj(state), false, false, false),
                );
                let out = Value::Obj(obj);
                if !matches!(input, Value::Str(_)) {
                    let init = i.member_get(&out, "_init")?;
                    i.invoke(init, out.clone(), args)?;
                }
                Ok(out)
            }),
        );
        let get = self.new_native_fn(
            "get",
            1,
            Rc::new(move |i, this, args| {
                if let Some(Value::Str(key)) = args.first() {
                    let state = i.member_get(&this, "_state")?;
                    if let Value::Str(source) = i.member_get(&state, "source")? {
                        if let Some(value) = lookup(&source, key) {
                            return Ok(value.map_or(Value::Undefined, Value::str));
                        }
                    }
                }
                let fallback = i.member_get(&this, "_get")?;
                i.invoke(fallback, this, args)
            }),
        );
        // Only install on a fresh class prototype, never on a proxy or
        // a frozen object passed from JS.
        {
            let b = p.borrow();
            if !b.ic_plain.get()
                || !b.extensible
                || b.props.contains("get")
                || !b.props.get("constructor").is_some_and(|p| p.configurable())
            {
                drop(b);
                return Err(self.make_error("TypeError", "Invalid index prototype"));
            }
        }
        self.set_constructor_prototype(&ctor, proto);
        p.borrow_mut()
            .props
            .insert("get", Property::data(get.clone(), true, false, true));
        self.host_state.put(TextIndex {
            constructor: Rc::downgrade(ctor.as_obj().unwrap()),
            get: Rc::downgrade(get.as_obj().unwrap()),
            lookup,
        });
        Ok(ctor)
    }
}

fn integer(v: &Value) -> Option<u64> {
    let n = v.as_num_opt()?;
    (n >= 0.0 && n <= (1u64 << 53) as f64 && n.fract() == 0.0).then_some(n as u64)
}

pub(crate) fn reduce(
    i: &Interp,
    c: &Chunk,
    env: &crate::interpreter::Env,
    slots: &mut [Value],
    head: usize,
    jump: usize,
) -> Option<()> {
    use Op::*;
    let [LoadLocal(index), ops @ .., Add, StoreLocal(total), UpdateLocal(k, UpdKind::IncDiscard)] =
        c.ops.get(head..jump)?
    else {
        return None;
    };
    if index != k
        || index == total
        || ops.len() > 128
        || !matches!(ops.get(1..=2), Some([Lt, ..] | [_, Lt]))
    {
        return None;
    }
    let current = integer(slots.get(*index as usize)?)?;
    if current & 31 != 1
        || i.execution_control.is_some()
        || i.multi_realm()
        || i.constructing
        || i.depth + 4 >= crate::interpreter::MAX_EVAL_DEPTH
    {
        return None;
    }
    let plan = i.host_state.get::<TextIndex>()?;
    let at = ops.iter().take(3).position(|op| matches!(op, Lt))?;
    let [Lt, JumpIfFalse(exit), Tdz(temp), body @ ..] = &ops[at..] else {
        return None;
    };
    if index == temp || temp == total || *exit as usize != jump + 1 {
        return None;
    }
    let read = |op: &Op| match op {
        Const(n) => c.consts.get(*n as usize).cloned(),
        LoadLocal(s) if s != temp && s != index && s != total => slots.get(*s as usize).cloned(),
        LoadName(_, cache) => c.name_ic_hit(i, env, *cache),
        _ => None,
    };
    let member = |v: &Value, n: u32| i.host_own_data(v, &c.names[n as usize]).flatten();
    let property = |ops: &[Op]| match ops {
        [GetPropLocal(s, n, _)] => member(&read(&LoadLocal(*s))?, *n),
        [base, GetProp(n, _)] => member(&read(base)?, *n),
        [other] => read(other),
        _ => None,
    };
    let end = integer(&property(&ops[..at])?)?;
    if end > i32::MAX as u64 || end.saturating_sub(current) < 32 {
        return None;
    }
    let new = body.iter().take(6).position(|op| matches!(op, New(1, _)))?;
    let [New(1, _), StoreLocal(dest), LoadLocal(acc), rest @ ..] = &body[new..] else {
        return None;
    };
    if temp != dest || total != acc {
        return None;
    }
    let (ctor, input, indexed) = match &body[..new] {
        [ctor @ .., base, LoadLocal(s), GetElem] if s == index => {
            (property(ctor)?, read(base)?, true)
        }
        [ctor @ .., LoadLocal(s), GetElemLocal(base)] if s == index => {
            (property(ctor)?, read(&LoadLocal(*base))?, true)
        }
        [ctor @ .., input] => (property(ctor)?, read(input)?, false),
        _ => return None,
    };
    if !Rc::ptr_eq(ctor.as_obj()?, &plan.constructor.upgrade()?) {
        return None;
    }
    let proto = i.host_own_data(&ctor, "prototype")??;
    let method = i.host_own_data(&proto, "get")??;
    if !Rc::ptr_eq(method.as_obj()?, &plan.get.upgrade()?) {
        return None;
    }
    // Compile the reduction to a list of independent string slices.
    // Every operand is nonnegative. A safe final sum proves all partial
    // sums exactly representable, regardless of the association of +.
    let mut keys = Vec::new();
    let mut bias = 0u64;
    let mut depth = 0usize;
    let mut rest = rest;
    while !rest.is_empty() {
        match rest {
            [LoadLocal(s), GetMethod(m, _), key, CallWithThis(1, _), GetProp(n, _), tail @ ..]
                if s == temp
                    && &*c.names[*m as usize] == "get"
                    && &*c.names[*n as usize] == "length" =>
            {
                let Value::Str(key) = read(key)? else {
                    return None;
                };
                keys.push(key);
                depth += 1;
                rest = tail;
            }
            [Add, tail @ ..] if depth >= 2 => {
                depth -= 1;
                rest = tail;
            }
            [op, tail @ ..] => {
                bias = bias.checked_add(integer(&read(op)?)?)?;
                depth += 1;
                rest = tail;
            }
            _ => return None,
        }
    }
    if depth != 1 || keys.is_empty() {
        return None;
    }
    let amount = |text: &str| {
        let mut delta = bias;
        for key in &keys {
            let v = (plan.lookup)(text, key)??;
            delta = delta.checked_add(crate::jstr::unit_len(v) as u64)?;
        }
        Some(delta)
    };
    let mut stop = (end - 1).min(current + 65536);
    let mut sum = integer(slots.get(*total as usize)?)?;
    if indexed {
        let a = input.as_obj()?.try_borrow().ok()?;
        if !matches!(a.exotic, crate::value::Exotic::Array) || !a.ic_plain.get() {
            return None;
        }
        // Commit just the prefix before a hole, accessor, encoded
        // value or unsupported type. Retrying the whole array at every
        // latch would otherwise be quadratic on a late miss.
        let item = |k| {
            let p = a.props.get_index(k)?;
            if p.accessor() {
                return None;
            }
            let Value::Str(text) = p.value() else {
                return None;
            };
            amount(&text)
        };
        let limit = stop;
        stop = current;
        while stop < limit {
            let Some(delta) = item(stop as u32) else {
                break;
            };
            let Some(next) = sum.checked_add(delta).filter(|n| *n < 1 << 53) else {
                break;
            };
            sum = next;
            stop += 1;
        }
        if stop == current {
            return None;
        }
    } else {
        let Value::Str(text) = input else {
            return None;
        };
        sum = sum.checked_add((stop - current).checked_mul(amount(&text)?)?)?;
    }
    if sum >= 1 << 53 || i.is_interrupted() {
        return None;
    }
    slots[*total as usize] = Value::Num(sum as f64);
    slots[*index as usize] = Value::Num(stop as f64);
    Some(())
}
