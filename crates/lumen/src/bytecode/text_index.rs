//! Scalar replacement of transient text indexes in counted reductions.
//! Only host-created, side-effect-free string constructors and lookups
//! qualify. The final iteration runs normally to materialize the local.
use super::{Chunk, Interp, Op, UpdKind, Value};
use crate::value::{Object, Property};
use std::{
    cell::RefCell,
    rc::{Rc, Weak},
};

type Lookup = fn(&str, &str) -> Option<Value>;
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
                            return Ok(value);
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

pub(super) fn reduce(
    i: &Interp,
    c: &Chunk,
    slots: &mut [Value],
    head: usize,
    jump: usize,
) -> Option<()> {
    use Op::*;
    let [LoadLocal(index), bound, Lt, JumpIfFalse(exit), Tdz(temp), body @ .., Add, StoreLocal(total), UpdateLocal(k, UpdKind::IncDiscard)] =
        c.ops.get(head..jump)?
    else {
        return None;
    };
    if index != k
        || index == total
        || index == temp
        || temp == total
        || *exit as usize != jump + 1
        || i.execution_control.is_some()
        || i.multi_realm()
        || i.constructing
        || body.len() > 128
        || i.depth + 4 >= crate::interpreter::MAX_EVAL_DEPTH
    {
        return None;
    }
    let current = integer(slots.get(*index as usize)?)?;
    if current & 31 != 1 {
        return None;
    }
    let plan = i.host_state.get::<TextIndex>()?;
    let read = |op: &Op| match op {
        Const(n) => c.consts.get(*n as usize),
        LoadLocal(s) if s != temp && s != index && s != total => slots.get(*s as usize),
        _ => None,
    };
    let end = integer(read(bound)?)?;
    if end > i32::MAX as u64 || end.saturating_sub(current) < 32 {
        return None;
    }
    let [ctor, input, New(1, _), StoreLocal(dest), LoadLocal(acc), rest @ ..] = body else {
        return None;
    };
    if temp != dest || total != acc {
        return None;
    }
    let ctor = match ctor {
        GetPropLocal(s, n, _) => {
            i.host_own_data(read(&LoadLocal(*s))?, &c.names[*n as usize])??
        }
        other => read(other)?.clone(),
    };
    if !Rc::ptr_eq(ctor.as_obj()?, &plan.constructor.upgrade()?) {
        return None;
    }
    let proto = i.host_own_data(&ctor, "prototype")??;
    let method = i.host_own_data(&proto, "get")??;
    if !Rc::ptr_eq(method.as_obj()?, &plan.get.upgrade()?) {
        return None;
    }
    let Value::Str(text) = read(input)? else {
        return None;
    };
    let mut rest = rest;
    let mut stack = Vec::new();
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
                let Value::Str(v) = (plan.lookup)(text, key)? else {
                    return None;
                };
                stack.push(crate::jstr::unit_len(&v) as u64);
                rest = tail;
            }
            [Add, tail @ ..] => {
                let a = stack.pop()?;
                let b = stack.pop()?;
                stack.push(a.checked_add(b)?);
                rest = tail;
            }
            [op, tail @ ..] => {
                stack.push(integer(read(op)?)?);
                rest = tail;
            }
            _ => return None,
        }
    }
    let [delta] = stack.as_slice() else {
        return None;
    };
    let n = end - current - 1;
    let sum = integer(slots.get(*total as usize)?)?.checked_add(n.checked_mul(*delta)?)?;
    if sum >= 1 << 53 || i.is_interrupted() {
        return None;
    }
    slots[*total as usize] = Value::Num(sum as f64);
    slots[*index as usize] = Value::Num((end - 1) as f64);
    Some(())
}
