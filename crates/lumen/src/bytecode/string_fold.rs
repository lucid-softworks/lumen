//! Speculative string reductions over dense arrays. Interpret the loop body
//! once with symbolic elements, retaining only guarded loads, tests, output
//! fragments and final stores. A miss restarts at the original loop header.
//! No JS runs between validation and commit.
use super::array_fold::own;
use super::{Chunk, Op, UpdKind};
use crate::{
    ast::Function,
    builtins,
    interpreter::{Interp, Scope},
    jit::JitCtx,
    lstr::LStr,
    value::{Callable, Exotic, Gc, Property, Value},
};
use std::{
    cell::RefCell,
    rc::{Rc, Weak},
};
mod record;
const MAX_ROWS: usize = 4096;
const MAX_BYTES: usize = 4 << 20;

// Native entry points are shared by realms. Pin the actual function
// objects alongside the other realm intrinsics before author code runs.
pub(crate) fn remember(i: &mut Interp) {
    for (method, key) in [
        (Some(&i.function_proto), "call", "%FunctionCall%"),
        (Some(&i.array_proto), "concat", "%ArrayConcat%"),
        (
            i.extra_protos.get("%ArrayConstructor%"),
            "isArray",
            "%ArrayIsArray%",
        ),
        (i.extra_protos.get("RegExp"), "test", "%RegExpTest%"),
        (i.extra_protos.get("RegExp"), "exec", "%RegExpExec%"),
    ]
    .map(|(owner, name, key)| (owner.and_then(|o| own(o, name)), key))
    {
        if let Some(method) = method {
            i.extra_protos.insert(key, method);
        }
    }
}

// A successful fold jumps over the native loop-header poll. Check live
// deadlines here too, including guards installed after compilation.
fn poll(i: &Interp) -> Option<()> {
    (!i.is_interrupted() && !i.execution_control.as_ref().is_some_and(|c| c.expired()))
        .then_some(())
}

pub(crate) fn candidate(ops: &[Op], pc: usize) -> Option<usize> {
    use Op::*;
    let [LoadLocal(k), LoadLocal(n), Lt, JumpIfFalse(end), ..] = ops.get(pc..)? else {
        return None;
    };
    let end = *end as usize;
    let [body @ .., UpdateLocal(s, UpdKind::IncDiscard), Jump(head)] = ops.get(pc + 4..end)? else {
        return None;
    };
    (k != n
        && s == k
        && *head as usize == pc
        && end < ops.len()
        && body.len() <= 64
        && body
            .iter()
            .filter(|o| matches!(o, Call(..) | CallWithThis(..)))
            .count()
            == 1
        && body.iter().any(|o| matches!(o, LoadCap(_))))
    .then_some(end)
}

#[derive(PartialEq, Clone, Debug)]
enum Source {
    Slot(u16),
    Capture(Rc<str>),
    Name(usize, Rc<str>),
    Field(usize, Rc<str>),
    NumberProto,
    ArrayProto,
    FunctionProto,
    ObjectProto,
}
enum Expected {
    Scalar(Value),
    Array,
    Object,
    User(Weak<Function>),
    Native(Weak<RefCell<crate::value::Object>>),
}
struct Input {
    source: Source,
    expect: Expected,
}
struct Frame<'a> {
    i: &'a Interp,
    env: &'a RefCell<Scope>,
    slots: &'a [Value],
    counter: u16,
    limit: usize,
}
// Check each receiver and every traversed prototype instead of requiring
// that no unrelated Proxy has ever been created in this interpreter.
fn plain(i: &Interp, o: &Gc) -> bool {
    let b = o.borrow();
    !i.htmldda.iter().any(|h| Rc::ptr_eq(h, o))
        && b.ic_plain.get()
        && i.ordinary_get_ptr(Rc::as_ptr(o) as usize)
        && !Rc::ptr_eq(o, &i.global)
        && (!i.multi_realm() || !i.realms.contains_key(&(Rc::as_ptr(o) as usize)))
        && matches!(b.exotic, Exotic::None | Exotic::Array | Exotic::NumWrap(_))
}
fn data(i: &Interp, o: &Gc, key: &str, write: bool) -> Option<Value> {
    let mut cur = o.clone();
    for _ in 0..8 {
        if matches!(key, "caller" | "arguments") || !plain(i, &cur) {
            return None;
        }
        let next = {
            let b = cur.borrow();
            if !b.props.eager_storage() && !b.props.readable_function_fields() {
                return None;
            }
            if let Some(p) = b.props.get(key) {
                return (!p.accessor() && (!write || p.writable())).then(|| p.value());
            }
            b.proto.clone()
        };
        let Some(p) = next else {
            return Some(Value::Undefined);
        };
        cur = p;
    }
    None
}
fn object(values: &[Value], j: usize) -> Option<&Gc> {
    values.get(j)?.as_obj()
}
fn binding(scope: &Scope, key: &str) -> Option<Value> {
    let b = scope.vars.get(key)?;
    (b.initialized && b.import_ref.is_none() && !scope.under_with).then(|| b.value.clone())
}
impl Frame<'_> {
    fn read(&self, s: &Source, values: &[Value], acc: &str) -> Option<Value> {
        let i = self.i;
        Some(match s {
            Source::Slot(k) => self.slots.get(*k as usize)?.clone(),
            Source::Capture(key) => {
                if &**key == acc {
                    return None;
                }
                binding(&self.env.borrow(), key)?
            }
            Source::Name(j, key) => {
                let b = object(values, *j)?.borrow();
                let Callable::User(u) = &b.call else {
                    return None;
                };
                let mut cur = u.env.clone();
                for _ in 0..16 {
                    if Rc::ptr_eq(&cur, &i.global_env)
                        || (std::ptr::eq(&*cur, self.env) && &**key == acc)
                    {
                        return None;
                    }
                    let next = {
                        let e = cur.borrow();
                        if e.under_with {
                            return None;
                        }
                        if e.vars.contains_key(key) {
                            return binding(&e, key);
                        }
                        e.parent.clone()?
                    };
                    cur = next;
                }
                return None;
            }
            Source::Field(j, k) => data(i, object(values, *j)?, k, false)?,
            Source::NumberProto => Value::Obj(i.number_proto.clone()),
            Source::FunctionProto => Value::Obj(i.function_proto.clone()),
            Source::ArrayProto => Value::Obj(i.array_proto.clone()),
            Source::ObjectProto => Value::Obj(i.object_proto.clone()),
        })
    }
}
impl Expected {
    fn new(i: &Interp, v: &Value) -> Option<Self> {
        let Value::Obj(o) = v else {
            return matches!(
                v,
                Value::Num(_) | Value::Bool(_) | Value::Str(_) | Value::Undefined | Value::Null
            )
            .then(|| Self::Scalar(v.clone()));
        };
        if !plain(i, o) || i.class_info.contains_key(&(Rc::as_ptr(o) as usize)) {
            return None;
        }
        let b = o.borrow();
        Some(match &b.call {
            Callable::Native(_)
                if Rc::ptr_eq(o, &i.function_proto)
                    || Rc::ptr_eq(b.proto.as_ref()?, &i.function_proto) =>
            {
                Self::Native(Rc::downgrade(o))
            }
            Callable::User(u)
                if !u.env.borrow().under_with
                    && (!i.multi_realm() || super::iterator_entry::same_realm(i, &u.env)) =>
            {
                Self::User(Rc::downgrade(&u.func))
            }
            Callable::None if matches!(b.exotic, Exotic::Array) => Self::Array,
            Callable::None => Self::Object,
            _ => return None,
        })
    }
    fn matches(&self, i: &Interp, v: &Value) -> bool {
        match (self, Self::new(i, v)) {
            (Self::Scalar(a), Some(Self::Scalar(b))) => same(a, &b),
            (Self::Object, Some(Self::Object)) | (Self::Array, Some(Self::Array)) => true,
            (Self::User(a), Some(Self::User(b))) => a.ptr_eq(&b),
            (Self::Native(a), Some(Self::Native(b))) => a.ptr_eq(&b),
            _ => false,
        }
    }
}
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Undefined, Value::Undefined) | (Value::Null, Value::Null) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Num(x), Value::Num(y)) => x.to_bits() == y.to_bits(),
        (Value::Str(x), Value::Str(y)) => x == y,
        _ => false,
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
enum Number {
    Index,
    Length,
    Constant(i32),
    Temp(usize),
}
impl Number {
    fn get(self, index: i32, n: i32, temps: &[i32]) -> i32 {
        match self {
            Self::Index => index,
            Self::Length => n,
            Self::Constant(k) => k,
            Self::Temp(j) => temps[j],
        }
    }
}
#[derive(Clone, Debug, PartialEq)]
enum Store {
    Number(Number),
    Equal(Number, Number, bool),
    Bool(bool),
}
impl Store {
    fn value(&self, idx: i32, n: i32, t: &[i32]) -> Value {
        let val = |v: Number| v.get(idx, n, t);
        match *self {
            Self::Number(v) => Value::Num(val(v) as f64),
            Self::Equal(a, b, inv) => Value::Bool((val(a) == val(b)) ^ inv),
            Self::Bool(b) => Value::Bool(b),
        }
    }
}
#[derive(Clone, Debug)]
enum Part {
    Literal(String),
    Field(usize),
    Integer(Number),
    Prefix,
}
struct Field {
    key: Rc<str>,
    slot: usize,
    boolean: Option<bool>,
    reject: Option<Box<[bool; 256]>>,
    checked: Vec<Option<LStr>>,
}

impl Field {
    // A retained string cannot be mutated in place. Match the live data
    // property against its owner before reusing a negative character test.
    // Only keep short strings, and bound storage independently of the array.
    #[inline]
    fn text(&mut self, p: &Property, index: usize) -> Option<LStr> {
        let slot = index % 128;
        if let Some(Some(s)) = self.checked.get(slot) {
            if p.holds_string(s) {
                return Some(s.clone());
            }
        }
        let Value::Str(s) = p.value() else {
            return None;
        };
        if !s.ascii_hint() || s.len() > 4096 {
            return None;
        }
        if let Some(table) = &self.reject {
            if s.bytes().any(|b| table[b as usize]) {
                return None;
            }
            if s.len() <= 128 {
                if slot >= self.checked.len() {
                    self.checked.resize_with(slot + 1, || None);
                }
                self.checked[slot] = Some(s.clone());
            }
        }
        Some(s)
    }
}
/// One forward path. The branch predicates apply to the current row,
/// while Plan::load checks dependencies shared by all paths once per loop.
#[derive(Default)]
struct Arm {
    fields: Vec<Field>,
    calc: Vec<(Number, Number, bool)>,
    tests: Vec<(Number, bool)>,
    output: Vec<Part>,
    writes: Vec<Store>,
}
#[derive(Default)]
struct Plan {
    inputs: Vec<Input>,
    array: Option<usize>,
    acc: Option<Rc<str>>,
    callback: Option<usize>,
    stores: Vec<(usize, Rc<str>)>,
    unchanged: Vec<(usize, Rc<str>, Value)>,
    array_protocol: bool,
    concat: Vec<usize>,
    regex: Vec<(usize, Weak<crate::regex::Regex>)>,
    creates: Vec<(usize, Rc<str>)>,
    arms: Vec<Arm>,
}
pub(crate) struct Site {
    pc: usize,
    plan: Plan,
    misses: u8,
}

impl Site {
    pub(super) fn active(&self) -> bool {
        !self.plan.arms.is_empty()
    }
}
impl Plan {
    fn validate(&self, f: &Frame, values: &[Value]) -> Option<()> {
        let i = f.i;
        let key = self.acc.as_ref()?;
        let b = f.env.borrow();
        let a = b.vars.get(key)?;
        if !a.mutable
            || !a.initialized
            || a.import_ref.is_some()
            || !matches!(&a.value,Value::Str(s) if s.is_empty())
        {
            return None;
        }
        let o = object(values, self.callback?)?.borrow();
        if !matches!(&o.call,Callable::User(u) if std::ptr::eq(&*u.env,f.env)) {
            return None;
        }
        for (j, k, v) in &self.unchanged {
            let o = object(values, *j)?.borrow();
            if !o.props.eager_storage() {
                return None;
            }
            let p = o.props.get(k)?;
            if p.accessor() || !p.writable() || !same(&p.value(), v) {
                return None;
            }
        }
        for (j, k) in &self.creates {
            data(i, object(values, *j)?, k, true)?;
        }
        for (j, k) in &self.stores {
            let target = object(values, *j)?;
            let obj = target.borrow();
            if !matches!(obj.exotic, Exotic::None)
                || !matches!(obj.call, Callable::None)
                || !obj.props.eager_storage()
                || !obj.extensible
                || !obj
                    .proto
                    .as_ref()
                    .is_some_and(|p| Rc::ptr_eq(p, &i.object_proto))
                || obj.props.contains(k)
                || Rc::ptr_eq(target, &i.object_proto)
            {
                return None;
            }
            data(i, &i.object_proto, k, true)?;
        }
        if self.array_protocol {
            let key = builtins::well_known_key(i, "isConcatSpreadable")?;
            if !matches!(data(i, &i.array_proto, &key, false)?, Value::Undefined) {
                return None;
            }
            super::array_fold::default_array_species(i)?;
            for j in &self.concat {
                let a = object(values, *j)?;
                if !matches!(data(i, a, &key, false)?, Value::Undefined)
                    || !matches!(data(i,a,"length",false)?,Value::Num(n) if n==0.)
                {
                    return None;
                }
            }
        }
        if !self.regex.is_empty() {
            let proto = i.extra_protos.get("RegExp")?;
            if !Rc::ptr_eq(&own(proto, "test")?, i.extra_protos.get("%RegExpTest%")?)
                || !Rc::ptr_eq(&own(proto, "exec")?, i.extra_protos.get("%RegExpExec%")?)
            {
                return None;
            }
            for (j, re) in &self.regex {
                let a = object(values, *j)?;
                if !matches!(a.borrow().proto.as_ref(),Some(p) if Rc::ptr_eq(p,i.extra_protos.get("RegExp")?))
                    || a.borrow().props.contains("test")
                    || Rc::as_ptr(&builtins::inherited_exec_program(i, a)?) != re.as_ptr()
                {
                    return None;
                }
            }
        }
        Some(())
    }
}
impl Arm {
    fn append(
        &mut self,
        row: &crate::value::Object,
        index: i32,
        n: i32,
        out: &mut String,
        temps: &mut [i32; 16],
    ) -> Option<()> {
        for (j, &(a, b, rem)) in self.calc.iter().enumerate() {
            let x = a.get(index, n, temps);
            let y = b.get(index, n, temps);
            temps[j] = if rem {
                if x < 0 || y <= 0 {
                    return None;
                }
                x % y
            } else {
                x.checked_sub(y)?
            };
        }
        for &(number, expected) in &self.tests {
            if (number.get(index, n, temps) != 0) != expected {
                return None;
            }
        }
        let mut strings: [Option<LStr>; 8] = Default::default();
        for (k, field) in self.fields.iter_mut().enumerate() {
            let (key, p) = row.props.entry_at(field.slot)?;
            if (!Rc::ptr_eq(key, &field.key) && key != &field.key) || p.accessor() {
                return None;
            }
            if let Some(expected) = field.boolean {
                if !matches!(p.value(), Value::Bool(b) if b == expected) {
                    return None;
                }
            } else {
                strings[k] = Some(field.text(p, index as usize)?);
            }
        }
        for part in &self.output {
            match part {
                Part::Prefix => return None,
                Part::Literal(s) => out.push_str(s),
                Part::Field(k) => out.push_str(strings[*k].as_ref()?),
                Part::Integer(x) => {
                    let x = x.get(index, n, temps);
                    if (0..10).contains(&x) {
                        out.push((b'0' + x as u8) as char)
                    } else {
                        out.push_str(&x.to_string())
                    }
                }
            }
            if out.len() > MAX_BYTES {
                return None;
            }
        }
        Some(())
    }
}

impl Plan {
    fn load(&self, f: &Frame) -> Option<Vec<Value>> {
        let mut values = Vec::with_capacity(self.inputs.len());
        for input in &self.inputs {
            let v = f.read(&input.source, &values, self.acc.as_deref()?)?;
            if !input.expect.matches(f.i, &v) {
                return None;
            }
            values.push(v);
        }
        let a = object(&values, self.array?)?.borrow();
        if f.i.multi_realm() && !Rc::ptr_eq(a.proto.as_ref()?, &f.i.array_proto) {
            return None;
        }
        if !matches!(a.props.length_property()?.value(), Value::Num(v) if v == f.limit as f64) {
            return None;
        }
        drop(a);
        self.validate(f, &values)?;
        Some(values)
    }
    // The bound can be independent of the source. Require an own data
    // element at every index so that neither holes nor inherited getters
    // can invalidate the recorded membership tests.
    #[inline]
    fn row(&self, f: &Frame, values: &[Value], index: i32) -> Option<Gc> {
        let a = object(values, self.array?)?.borrow();
        let p = a.props.get_index(index as u32)?;
        if p.accessor() {
            return None;
        }
        let v = p.value();
        let Value::Obj(row) = v else {
            return None;
        };
        if !plain(f.i, &row) {
            return None;
        }
        let obj = row.borrow();
        if (f.i.multi_realm() && !Rc::ptr_eq(obj.proto.as_ref()?, &f.i.object_proto))
            || !matches!(obj.exotic, Exotic::None)
            || !matches!(obj.call, Callable::None)
            || !obj.props.eager_storage()
        {
            return None;
        }
        drop(obj);
        Some(row)
    }
    fn run(&mut self, f: &Frame, c: &Chunk, pc: usize) -> Option<()> {
        let mut values = if self.arms.is_empty() {
            vec![]
        } else {
            self.load(f)?
        };
        let mut out = String::new();
        let mut temps = [0; 16];
        let mut selected = 0;
        let n = f.limit as i32;
        for index in 0..n {
            poll(f.i)?;
            let mut found = false;
            if !self.arms.is_empty() {
                let row = self.row(f, &values, index)?;
                let row = row.borrow();
                for k in 0..self.arms.len() {
                    let mut j = selected + k;
                    if j >= self.arms.len() {
                        j -= self.arms.len();
                    }
                    let len = out.len();
                    if self.arms[j]
                        .append(&row, index, n, &mut out, &mut temps)
                        .is_some()
                    {
                        selected = j;
                        found = true;
                        break;
                    }
                    out.truncate(len);
                }
            }
            if !found {
                if self.arms.len() >= 8 {
                    return None;
                }
                let arm = record::build(f, c, pc, index, self, &mut values)?;
                selected = self.arms.len();
                self.arms.push(arm);
                values = self.load(f)?;
                let row = self.row(f, &values, index)?;
                let row = row.borrow();
                self.arms[selected].append(&row, index, n, &mut out, &mut temps)?;
            }
            if index == 0 {
                out.reserve(out.len().checked_mul(f.limit)?.min(MAX_BYTES));
            }
        }
        #[cfg(test)]
        let _deadline = tests::before_commit(f.i);
        poll(f.i)?;
        // No more fallible guards after the first store. Recording excluded
        // all reads of written keys, so intermediate values are unobservable.
        let mut env = f.env.borrow_mut();
        let acc = env.vars.get_mut(self.acc.as_deref()?)?;
        for ((j, key), store) in self.stores.iter().zip(&self.arms[selected].writes) {
            let target = values[*j].as_obj().unwrap();
            target
                .borrow_mut()
                .props
                .insert(key.clone(), Property::plain(store.value(n - 1, n, &temps)));
        }
        acc.value = Value::from_string(out);
        Some(())
    }
}

// The caller enters on fallthrough with live wide slots. No references
// derived from the current activation survive this helper. Return -1 to
// terminate, 0 to retry normally, or 1 to skip the committed loop.
pub(crate) unsafe extern "sysv64" fn enter(ctx: *mut JitCtx, pc: u32, sp: *mut Value) -> i32 {
    let ctx = unsafe { &*ctx };
    let c = unsafe { &*ctx.chunk };
    let i = unsafe { &*ctx.interp };
    let pc = pc as usize;
    if poll(i).is_none() {
        return -1;
    }
    if ctx.slots_packed
        || ctx.stack_base != sp
        || ctx.opstat_enabled
        || ctx.callstat_enabled
        || i.constructing
        || !c.inline_location(pc).is_null()
        || i.depth + 64 >= crate::interpreter::MAX_EVAL_DEPTH
        || !c.makes_env()
        || ctx.n_slots != c.n_slots
        || ctx.env_raw.is_null()
    {
        return 0;
    }
    let (Op::LoadLocal(k), Op::LoadLocal(n)) = (c.ops[pc], c.ops[pc + 1]) else {
        return 0;
    };
    let slots = unsafe { std::slice::from_raw_parts(ctx.slots, ctx.n_slots) };
    let (Value::Num(start), Value::Num(limit)) = (&slots[k as usize], &slots[n as usize]) else {
        return 0;
    };
    if start.to_bits() != 0 || !(2.0..=MAX_ROWS as f64).contains(limit) || limit.fract() != 0. {
        return 0;
    }
    let limit = *limit;
    let env = unsafe { &*ctx.env_raw.cast::<RefCell<Scope>>() };
    let frame = Frame {
        i,
        env,
        slots,
        counter: k,
        limit: limit as usize,
    };
    let mut sites = c.string_folds.borrow_mut();
    let j = sites.iter().position(|s| s.pc == pc).unwrap_or_else(|| {
        sites.push(Site {
            pc,
            plan: Plan::default(),
            misses: 0,
        });
        sites.len() - 1
    });
    let site = &mut sites[j];
    if site.misses >= 4 {
        return 0;
    }
    if site.plan.run(&frame, c, pc).is_none() {
        site.plan = Plan::default();
        if i.is_interrupted() {
            return -1;
        }
        site.misses += 1;
        return 0;
    }
    // The frame borrow ends here. The guarded counter is an unboxed
    // local in the current activation, with no captured binding to sync.
    unsafe { *ctx.slots.add(k as usize) = Value::Num(limit) };
    1
}

#[cfg(test)]
mod tests {
    use crate::value::{Callable, Value};
    use crate::{bytecode::Tier, Completion, Engine};

    use crate::execution::{ExecutionControl, ExecutionGuard};
    use std::time::Duration;

    #[derive(Clone, Copy)]
    enum Stop {
        Cancel,
        Deadline,
        #[cfg(feature = "embed")]
        Interrupt,
    }
    thread_local! {
        static STOP: std::cell::Cell<Option<Stop>> = const { std::cell::Cell::new(None) };
    }

    // Inject a stop deterministically after the last row, without races or sleeps.
    pub(super) fn before_commit(i: &crate::interpreter::Interp) -> Option<ExecutionGuard> {
        match STOP.take()? {
            Stop::Cancel => i.execution_control.as_ref().unwrap().cancel(),
            Stop::Deadline => {
                return Some(i.execution_control.as_ref().unwrap().enter(Duration::ZERO))
            }
            #[cfg(feature = "embed")]
            Stop::Interrupt => i
                .interrupt
                .as_ref()
                .unwrap()
                .store(true, std::sync::atomic::Ordering::Relaxed),
        }
        None
    }

    const REDUCE: &str = r#"
        function collect(a, state, transform) {
            var result = "";
            function visit(k, last) {
                state.position = k;
                state.final = last;
                result += transform(a[k], k);
            }
            var n = a.length;
            for (var k = 0; k < n; ++k)
                k in a && visit(k, k === a.length - 1);
            return result;
        }
        function printItem(item, k) {
            return (item.on ? "+" : "-") + item.text + ":" + (k % 3) + ";";
        }
        var values = [{on:false,text:"A"},{on:true,text:"B"},{on:false,text:"C"}];
        function drive(fn) { return collect(values, {}, fn); }
    "#;

    fn eval(e: &mut Engine, src: &str) -> String {
        match e.eval(src, false).unwrap() {
            Completion::Value(v) => v,
            Completion::Throw { name, message } => panic!("{name} {message}"),
        }
    }

    #[test]
    fn controlled_reduction_stops_before_any_stores() {
        for stop in [
            Stop::Cancel,
            Stop::Deadline,
            #[cfg(feature = "embed")]
            Stop::Interrupt,
        ] {
            let mut e = Engine::new();
            let control = ExecutionControl::default();
            e.interp.set_execution_control(control.clone());
            let _outer = control.enter(Duration::from_secs(60));
            #[cfg(feature = "embed")]
            e.set_interrupt_flag(Default::default());
            e.set_tier(Tier::Jit);
            e.set_tier_threshold(0);
            eval(&mut e, REDUCE);
            eval(
                &mut e,
                "var other=$262.createRealm(), dest={}; drive(printItem)",
            );
            assert_arms(&mut e, 2);
            let env = e.interp.global_env.clone();
            let Ok(Value::Obj(dest)) = e.interp.get_var("dest", &env) else {
                panic!()
            };
            STOP.set(Some(stop));
            let result = e
                .eval(
                    r#"
                try { collect(values, dest, printItem) }
                catch(e) { dest.caught = true }
                finally { dest.done = true }
            "#,
                    false,
                )
                .unwrap();
            assert!(STOP.take().is_none());
            // Worker interruption stops the script with its previous completion.
            // Only sticky host cancellation is reported as a thrown completion.
            assert_eq!(
                matches!(result, Completion::Throw { .. }),
                control.is_cancelled()
            );
            assert!(e.interp.is_interrupted());
            for key in ["position", "final", "caught", "done"] {
                assert!(!dest.borrow().props.contains(key), "{key}");
            }
        }
    }

    #[test]
    fn regexp_guards_follow_the_active_realm_after_warmup() {
        let mut e = Engine::new();
        e.set_tier(Tier::Jit);
        e.set_tier_threshold(0);
        eval(&mut e, REDUCE);
        eval(
            &mut e,
            r#"
            function printerFor(re) {
                return function(row) { return re.test(row.text) ? "!" : row.text; };
            }
            var printer = printerFor(/[!]/);
            drive(printer);
        "#,
        );
        assert_arms(&mut e, 1);
        assert_eq!(
            eval(&mut e, "var other = $262.createRealm(); drive(printer)"),
            "ABC"
        );
        assert_arms(&mut e, 1);
        // The foreign function has the same Rust entry point.
        assert_eq!(
            eval(
                &mut e,
                "RegExp.prototype.exec = other.global.RegExp.prototype.exec; drive(printer)"
            ),
            "ABC"
        );
        assert_arms(&mut e, 0);
        assert_eq!(
            eval(
                &mut e,
                r#"
            var log = "";
            RegExp.prototype.exec = function(s) { log += s; return {}; };
            drive(printer) + log
        "#
            ),
            "!!!ABC"
        );
    }

    #[test]
    fn unrelated_proxies_are_safe_but_proxy_rows_run_their_traps() {
        let mut e = Engine::new();
        e.set_tier(Tier::Jit);
        e.set_tier_threshold(0);
        eval(&mut e, REDUCE);
        eval(
            &mut e,
            "var unrelated = new Proxy({}, {}); drive(printItem)",
        );
        assert_arms(&mut e, 2);
        assert_eq!(
            eval(
                &mut e,
                r#"
            var log = "", dest = {};
            values[2] = new Proxy(values[2], {
                get(target, key) { log += key + dest.position; return target[key]; }
            });
            collect(values, dest, printItem) + log
        "#
            ),
            "-A:0;+B:1;-C:2;on2text2"
        );
        assert_arms(&mut e, 0);
    }

    #[test]
    fn foreign_rows_callbacks_and_methods_leave_the_loop_to_js() {
        let mut e = Engine::new();
        e.set_tier(Tier::Jit);
        e.set_tier_threshold(0);
        eval(&mut e, REDUCE);
        eval(&mut e, "var other=$262.createRealm(); drive(printItem)");
        assert_arms(&mut e, 2);
        assert_eq!(
            eval(
                &mut e,
                r#"
            var local = values[2];
            values[2] = other.evalScript('({on:true,text:"Z"})');
            drive(printItem)
        "#
            ),
            "-A:0;+B:1;+Z:2;"
        );
        assert_arms(&mut e, 0);
        assert_eq!(
            eval(
                &mut e,
                "values[2]=local; drive(other.evalScript('(function(x){return x.text})'))"
            ),
            "ABC"
        );
        assert_arms(&mut e, 0);
        eval(
            &mut e,
            "function join(x){return [x.text].concat([])[0]} drive(join)",
        );
        assert_arms(&mut e, 1);
        assert_eq!(
            eval(
                &mut e,
                "Array.prototype.concat=other.global.Array.prototype.concat; drive(join)"
            ),
            "ABC"
        );
        assert_arms(&mut e, 0);
    }

    #[test]
    fn rebinds_inputs_and_commits_only_after_the_last_element() {
        let mut e = Engine::new();
        e.set_tier(Tier::Jit);
        e.set_tier_threshold(0);
        eval(&mut e, REDUCE);
        assert_eq!(
            eval(
                &mut e,
                "var s = {}; collect(values,s,printItem) + s.position + s.final"
            ),
            "-A:0;+B:1;-C:2;2true"
        );
        assert_arms(&mut e, 2);
        assert_eq!(
            eval(
                &mut e,
                "values[0].text='z'; values[1].on=false; drive(printItem)"
            ),
            "-z:0;-B:1;-C:2;"
        );
        assert_eq!(
            eval(
                &mut e,
                r#"
            var log = "", dest = {};
            Object.defineProperty(values[2], "text", {get(){log += dest.position; return "x"}});
            collect(values,dest,printItem) + log;
        "#
            ),
            "-z:0;-B:1;-x:2;2"
        );
        assert_eq!(
            eval(
                &mut e,
                r#"
            var calls = 0;
            delete values[1];
            drive(function(x,k) { calls++; return "!" + k; }) + calls;
        "#
            ),
            "!0!22"
        );
    }

    #[test]
    fn inherited_setters_and_late_throws_run_exactly_once() {
        let mut e = Engine::new();
        e.set_tier(Tier::Jit);
        e.set_tier_threshold(0);
        eval(&mut e, REDUCE);
        eval(&mut e, "drive(printItem)");
        assert_eq!(
            eval(
                &mut e,
                r#"
            var writes = "", dest = Object.create({ set position(n) { writes += n; } });
            Object.defineProperty(values[1], "on", {get() { throw "stop"; }});
            try { collect(values,dest,printItem); } catch (err) { writes += err; }
            writes;
        "#
            ),
            "01stop"
        );
    }
    fn assert_arms(e: &mut Engine, count: usize) {
        let env = e.interp.global_env.clone();
        let Ok(Value::Obj(o)) = e.interp.get_var("collect", &env) else {
            panic!()
        };
        {
            let object = o.borrow();
            let Callable::User(u) = &object.call else {
                panic!()
            };
            let chunk = u.func.code.get().unwrap().as_ref().unwrap();
            assert_eq!(chunk.string_folds.borrow()[0].plan.arms.len(), count);
        }
    }

    #[test]
    fn native_dependencies_are_checked_again_on_every_entry() {
        let mut e = Engine::new();
        e.set_tier(Tier::Jit);
        e.set_tier_threshold(0);
        eval(&mut e, REDUCE);
        eval(
            &mut e,
            r#"
            function makePrinter(pattern) {
                return function(row) {
                    var parts = [row.text].concat([]);
                    return pattern.test(parts[0]) ? "!" : parts[0];
                };
            }
            var pattern = /[!?]/, printer = makePrinter(pattern);
        "#,
        );
        assert_eq!(eval(&mut e, "drive(printer)"), "ABC");
        assert_arms(&mut e, 1);
        assert_eq!(
            eval(
                &mut e,
                r#"
            var log = "";
            pattern.exec = function(s) { log += s; return null; };
            drive(printer) + log
        "#
            ),
            "ABCABC"
        );
        assert_eq!(eval(&mut e, "delete pattern.exec; drive(printer)"), "ABC");
        assert_arms(&mut e, 1);
        assert_eq!(
            eval(
                &mut e,
                r#"
            log = "";
            Object.defineProperty(Array, Symbol.species, {
                get() { log += "s"; return Array; }
            });
            drive(printer) + log
        "#
            ),
            "ABCsss"
        );
    }

    #[test]
    fn late_match_and_non_ascii_input_leave_no_partial_output() {
        let mut e = Engine::new();
        e.set_tier(Tier::Jit);
        e.set_tier_threshold(0);
        eval(&mut e, REDUCE);
        eval(
            &mut e,
            r#"
            function format(re) {
                return function(row) { return re.test(row.text) ? "!" : row.text; };
            }
            var printer = format(/x/);
        "#,
        );
        assert_eq!(eval(&mut e, "drive(printer)"), "ABC");
        assert_arms(&mut e, 1);
        assert_eq!(eval(&mut e, "values[2].text='x'; drive(printer)"), "AB!");
        assert_eq!(eval(&mut e, "values[2].text='é'; drive(printer)"), "ABé");
    }

    #[test]
    fn checked_fields_revalidate_after_collisions_and_mutation() {
        let mut e = Engine::new();
        e.set_tier(Tier::Jit);
        e.set_tier_threshold(0);
        eval(&mut e, REDUCE);
        eval(
            &mut e,
            r#"
            function format(re) {
                return function(row) { return re.test(row.text) ? "!" : row.text; };
            }
            var printer = format(/x/);
            for (var j = 3; j < 129; ++j) values.push({on:false,text:"a"});
        "#,
        );
        assert_eq!(eval(&mut e, "drive(printer).length"), "129");
        assert_arms(&mut e, 1);
        assert_eq!(
            eval(
                &mut e,
                r#"
            values[128].text = "P";
            values[1].text += "z";
            var s = drive(printer);
            s.slice(0,4) + s.slice(-1)
        "#
            ),
            "ABzCP"
        );
        assert_arms(&mut e, 1);
        assert_eq!(
            eval(&mut e, "values[1].text += 'x'; drive(printer).slice(0,3)"),
            "A!C"
        );
    }
}
