//! Trace bounded numeric loops through calls over ordinary data objects.
//! Record a path using private virtual objects. Reload numeric leaves and
//! recheck every control decision before committing any writes.
mod emit;
mod output;
use crate::interpreter::Scope;
pub(crate) use output::{candidate, enter, Cache};
mod record;
use super::{sys, Chunk, Op, UpdKind};
use crate::{
    builtins,
    fasthash::FastMap,
    interpreter::{Interp, MAX_EVAL_DEPTH},
    value::{Callable, Exotic, Gc, Object, Property, Value},
};
#[cfg(lumen_x64)]
pub(crate) use record::counted;
use std::{
    cell::RefCell,
    rc::{Rc, Weak},
};
type Pin = Weak<RefCell<Object>>;
const DEPTH: u32 = 40;

#[derive(Clone, Copy, Debug, PartialEq)]
enum V {
    U,
    Null,
    Bool(bool),
    Str,
    Num(usize),
    Obj(usize),
    Local(usize),
    #[cfg(lumen_x64)]
    Buffer,
    #[cfg(lumen_x64)]
    Row,
    #[cfg(lumen_x64)]
    Key,
    #[cfg(lumen_x64)]
    Table,
}
impl V {
    fn scalar(self, data: &[f64]) -> Option<Value> {
        Some(match self {
            Self::U => Value::Undefined,
            Self::Null => Value::Null,
            Self::Bool(b) => Value::Bool(b),
            Self::Num(n) => Value::Num(data[n]),
            _ => return None,
        })
    }
    fn obj(self) -> Option<usize> {
        if let V::Obj(x) = self {
            Some(x)
        } else {
            None
        }
    }
    fn num(self) -> Option<usize> {
        if let V::Num(x) = self {
            Some(x)
        } else {
            None
        }
    }
}
enum Source {
    Captured(Rc<str>),
    Closure(usize, Rc<str>),
    This,
    Arg(usize),
    Field(usize, Rc<str>),
}
struct Read {
    src: Source,
    expect: V,
}
struct Plan {
    output: Option<usize>,
    stores: Vec<usize>,
    reads: Vec<Read>,
    pins: Vec<(usize, Pin)>,
    // Properties written on freshly constructed objects must still be
    // creatable even if their prototype acquired a setter.
    inherited: Vec<(usize, Rc<str>)>,
    global: Option<(Rc<str>, usize)>,
    receiver_write: Option<(Rc<str>, V)>,
    argc: usize,
}
pub(crate) struct Code {
    plan: Plan,
    data: RefCell<Vec<f64>>,
    mem: *mut u8,
    len: usize,
    result: V,
}
impl Drop for Code {
    fn drop(&mut self) {
        unsafe { sys::free_exec(self.mem, self.len) }
    }
}

fn plain(i: &Interp, o: &Gc) -> bool {
    let b = o.borrow();
    let id = Rc::as_ptr(o) as usize;
    b.ic_plain.get()
        && matches!(b.exotic, Exotic::None | Exotic::Array)
        && i.ordinary_get_ptr(id)
        && !i.class_info.contains_key(&id)
        && !i.htmldda.iter().any(|v| Rc::ptr_eq(v, o))
}
fn lookup(i: &Interp, o: &Gc, key: &str, write: bool, receiver: &Gc) -> Option<Value> {
    let mut o = o.clone();
    for _ in 0..16 {
        if !plain(i, &o) {
            return None;
        }
        let b = o.borrow();
        if let Some(p) = b.props.get(key) {
            if p.accessor() || (write && !p.writable()) {
                return None;
            }
            return Some(p.value());
        }
        if Rc::ptr_eq(&o, &i.global) {
            return None;
        }
        let Some(parent) = b.proto.clone() else {
            return Some(Value::Undefined);
        };
        // Staged writes are visible through direct aliases. Do not allow
        // another object to observe them through inheritance.
        if Rc::ptr_eq(&parent, receiver) || Rc::ptr_eq(&parent, &i.global) {
            return None;
        }
        drop(b);
        o = parent;
    }
    None
}
fn allowed(i: &Interp) -> bool {
    i.depth + DEPTH + 4 < MAX_EVAL_DEPTH && i.proxies.is_empty() && !i.multi_realm()
}
impl Plan {
    fn reload(
        &self,
        i: &Interp,
        this: &Value,
        args: &[Value],
        scope: Option<&RefCell<Scope>>,
        data: &mut [f64],
    ) -> Option<Vec<Gc>> {
        let p = self;
        let mut objects = vec![i.global.clone()];
        let env = i.global_env.borrow();
        if p.global
            .as_ref()
            .is_some_and(|(key, _)| env.vars.contains_key(key.as_ref()))
        {
            return None;
        }
        for r in &p.reads {
            let v = match &r.src {
                Source::Captured(key) => output::resolve(i, scope?, key)?,
                Source::Closure(j, key) => {
                    let obj: &Gc = objects.get(*j)?;
                    let b = obj.try_borrow().ok()?;
                    let Callable::User(u) = &b.call else {
                        return None;
                    };
                    output::resolve(i, &u.env, key)?
                }
                Source::This => this.clone(),
                Source::Arg(k) => args.get(*k)?.clone(),
                Source::Field(j, key) => {
                    if *j == 0 && env.vars.contains_key(key.as_ref()) {
                        return None;
                    }
                    lookup(i, objects.get(*j)?, key, false, &objects[1])?
                }
            };
            match (r.expect, v) {
                (V::Obj(j), Value::Obj(o)) => {
                    if j == objects.len() {
                        if !plain(i, &o) || objects.iter().any(|a| Rc::ptr_eq(a, &o)) {
                            return None;
                        }
                        objects.push(o);
                    } else if !Rc::ptr_eq(objects.get(j)?, &o) {
                        return None;
                    }
                }
                (V::Num(n), Value::Num(x)) => data[n] = x,
                (V::Bool(b), Value::Bool(x)) if b == x => {}
                (V::Null, Value::Null) | (V::U, Value::Undefined) | (V::Str, Value::Str(_)) => {}
                _ => return None,
            }
        }
        drop(env);
        for (j, pin) in &p.pins {
            if pin.as_ptr() != Rc::as_ptr(objects.get(*j)?) {
                return None;
            }
        }
        Some(objects)
    }
}
impl Code {
    pub(crate) fn run(&self, i: &Interp, this: &Value, args: &[Value]) -> Option<Value> {
        self.execute(i, this, args, None)
    }
    fn execute(
        &self,
        i: &Interp,
        this: &Value,
        args: &[Value],
        scope: Option<&RefCell<Scope>>,
    ) -> Option<Value> {
        let p = &self.plan;
        if args.len() != p.argc || !allowed(i) {
            return None;
        }
        let mut data = self.data.try_borrow_mut().ok()?;
        let objects = p.reload(i, this, args, scope, &mut data)?;
        for (j, key) in &p.inherited {
            lookup(i, &objects[*j], key, true, &objects[1])?;
        }
        if let Some((key, _)) = &p.receiver_write {
            let o = &objects[1];
            let b = o.borrow();
            if !matches!(b.exotic, Exotic::None)
                || !matches!(b.call, Callable::None)
                || (!b.extensible && b.props.get(key).is_none())
            {
                return None;
            }
            lookup(i, o, key, true, &objects[1])?;
        }
        let mut global = i.global.borrow_mut();
        let out = if let Some((key, slot)) = &p.global {
            let prop = global.props.get_mut(key)?;
            if prop.accessor() || !prop.writable() {
                return None;
            }
            Some((prop, *slot))
        } else {
            None
        };
        // SAFETY: emitted code only accesses fixed indices in this private
        // buffer and calls known numeric helpers. Its mapping lives with Code.
        let f: TraceEntry = unsafe { std::mem::transmute(self.mem) };
        if unsafe { f(data.as_mut_ptr()) } == 0 {
            return None;
        }
        if p.output.is_some() {
            let array = &objects[1];
            if !i.array_append_unshadowed(array) {
                return None;
            }
            let mut o = array.try_borrow_mut().ok()?;
            if !matches!(o.exotic, Exotic::Array) || !o.extensible {
                return None;
            }
            o.props.fill_empty_numeric(&p.stores, &data)?;
            return Some(this.clone());
        }
        let result = self.result.scalar(&data)?;
        if let Some((key, v)) = &p.receiver_write {
            let value = v.scalar(&data)?;
            let mut receiver = objects[1].borrow_mut();
            if let Some(prop) = receiver.props.get_mut(key) {
                prop.set_value(value)
            } else {
                receiver.props.insert(key.clone(), Property::plain(value));
            }
        }
        if let Some((prop, slot)) = out {
            prop.set_value(Value::Num(data[slot]));
        }
        Some(result)
    }
}
pub(crate) fn run(i: &Interp, c: &Chunk, this: &Value, args: &[Value]) -> Option<Value> {
    let code = c.numeric_trace.get_or_init(|| {
        if !c.uses_this()
            || !c
                .jit_ops()
                .iter()
                .any(|op| matches!(op, Op::CallWithThis(..)))
            || c.jit_ops()
                .iter()
                .enumerate()
                .filter(|(pc, op)| matches!(op,Op::Jump(t) if (*t as usize)<=*pc))
                .count()
                < 2
            || !allowed(i)
            || std::env::var_os("LUMEN_JIT_NO_TRACE").is_some()
        {
            return None;
        }
        record::compile(i, c, this, args)
    });
    code.as_ref()?.run(i, this, args)
}

#[cfg(test)]
mod tests;
#[cfg(lumen_arm64)]
type TraceEntry = unsafe extern "C" fn(*mut f64) -> i32;
#[cfg(lumen_x64)]
type TraceEntry = unsafe extern "sysv64" fn(*mut f64) -> i32;
