//! Summarize a period of a counted positive-integer reduction over plain
//! records. The index may choose rows or deltas through constant masks and
//! remainders. Simulate one period with a write overlay, recording the
//! linear terms contributed to the reduction. No JS or writes until every
//! operation, descriptor, alias and arithmetic bound has been checked.
use super::{Asm, Chunk, Op, Source, UpdKind};
use crate::{
    interpreter::{Env, Interp, MAX_EVAL_DEPTH},
    jit::JitCtx,
    value::{canonical_index, Callable, Exotic, Gc, Value},
};
use std::{mem::ManuallyDrop, rc::Rc};

pub(in crate::jit) fn emit(a: &mut Asm, src: &Source<'_>, head: usize, jump: usize) {
    use Op::*;
    #[cfg(feature = "embed")]
    if let Some(
        [LoadLocal(index), ops @ .., Add, StoreLocal(_), UpdateLocal(k, UpdKind::IncDiscard)],
    ) = src.jit_ops().get(head..jump)
    {
        if index == k && ops.len() <= 128 && ops.iter().any(|op| matches!(op, New(1, _))) {
            let skip = a.label();
            a.mem(&[0x41, 0x80], 0xbf, i32::from(*index) * 16);
            a.bytes(&[4]);
            a.jcc(0x85, skip);
            a.mem(&[0xf2, 0x41, 0x0f, 0x2c], 0x87, i32::from(*index) * 16 + 8);
            a.bytes(&[0x24, 31, 0x3c, 1]);
            a.jcc(0x85, skip);
            super::call_loop(a, run as *const () as usize, head as u64, jump as u32);
            a.bind(skip);
            return;
        }
    }
    let Some(
        [LoadLocal(index), Const(_) | LoadLocal(_), Lt, JumpIfFalse(_), body @ .., Add, StoreLocal(_), UpdateLocal(i, UpdKind::IncDiscard)],
    ) = src.jit_ops().get(head..jump)
    else {
        return;
    };
    if index != i
        || body.len() > 192
        || !body.iter().any(|o| matches!(o, GetElem))
        || !body
            .iter()
            .any(|o| matches!(o, CallWithThis(..) | GetPropLocal(..)))
    {
        return;
    }
    let skip = a.label();
    a.mem(&[0x41, 0x80], 0xbf, i32::from(*index) * 16);
    a.bytes(&[4]);
    a.jcc(0x85, skip);
    a.mem(&[0xf2, 0x41, 0x0f, 0x2c], 0x87, i32::from(*index) * 16 + 8);
    a.bytes(&[0xa8, 255]);
    a.jcc(0x85, skip);
    super::call_loop(a, run as *const () as usize, head as u64, jump as u32);
    a.bind(skip);
}

const MAX: u64 = (1 << 53) - 1;
fn natural(n: f64) -> Option<u64> {
    let x = n as u64;
    (x <= MAX && (x as f64).to_bits() == n.to_bits()).then_some(x)
}
fn literal(c: &Chunk, k: u32) -> Option<u64> {
    natural(f64::from_bits(c.jit_const_num(k)?))
}

// A field reference contributes its increment once per following period.
// Only direct additive reads may flow into the final sum.
#[derive(Clone)]
enum Term {
    Data(Value),
    Field(usize, u64),
    Number(u64, Vec<usize>),
    Sum,
}
impl Term {
    fn number(self) -> Option<(u64, Vec<usize>)> {
        match self {
            Self::Number(n, refs) => Some((n, refs)),
            Self::Data(Value::Num(n)) => Some((natural(n)?, vec![])),
            Self::Field(id, n) => Some((n, vec![id])),
            _ => None,
        }
    }
    fn value(self) -> Option<Value> {
        match self {
            Self::Data(v) => Some(v),
            _ => None,
        }
    }
    fn constant(self) -> Option<u64> {
        let (n, refs) = self.number()?;
        refs.is_empty().then_some(n)
    }
}
struct Field {
    obj: Gc,
    key: String,
    initial: u64,
    current: u64,
    reads: u64,
}
struct Period<'a> {
    interp: &'a Interp,
    env: &'a Env,
    fields: Vec<Field>,
    sum: u64,
    stride: usize,
    steps: usize,
}
impl Period<'_> {
    fn property(&mut self, receiver: Value, key: &str) -> Option<Term> {
        if let Value::Str(s) = &receiver {
            return (key == "length")
                .then(|| Term::Data(Value::Num(crate::jstr::unit_len(s) as f64)));
        }
        let o = receiver.as_obj()?;
        if canonical_index(key).is_some()
            || key.starts_with('\0')
            || !self.interp.ordinary_get_ptr(Rc::as_ptr(o) as usize)
        {
            return None;
        }
        let b = o.try_borrow().ok()?;
        if !b.ic_plain.get()
            || !matches!(b.exotic, Exotic::None)
            || !matches!(b.call, Callable::None)
        {
            return None;
        }
        let p = b.props.get(key)?;
        if p.accessor() {
            return None;
        }
        match p.value() {
            Value::Num(x) => {
                let n = natural(x)?;
                let idx = self
                    .fields
                    .iter()
                    .position(|f| Rc::ptr_eq(&f.obj, o) && f.key == key)
                    .unwrap_or_else(|| {
                        self.fields.push(Field {
                            obj: o.clone(),
                            key: key.to_owned(),
                            initial: n,
                            current: n,
                            reads: 0,
                        });
                        self.fields.len() - 1
                    });
                Some(Term::Field(idx, self.fields[idx].current))
            }
            v => Some(Term::Data(v)),
        }
    }

    fn call(&mut self, receiver: Value, callee: Value, args: &[Term], depth: u8) -> Option<Term> {
        let obj = callee.as_obj()?;
        let addr = Rc::as_ptr(obj) as usize;
        if depth > 3
            || !self.interp.ordinary_get_ptr(addr)
            || self.interp.class_info.contains_key(&addr)
        {
            return None;
        }
        let obj = obj.try_borrow().ok()?;
        let Callable::User(user) = &obj.call else {
            return None;
        };
        let f = &user.func;
        if f.is_generator || f.is_async || f.is_arrow {
            return None;
        }
        let c = f.code.get()?.as_ref()?;
        if !c.simple_params() || c.n_params() != args.len() || c.jit_ops().len() > 40 {
            return None;
        }
        self.execute(c, 0, c.jit_ops().len(), args, receiver, depth, None)
    }

    fn execute(
        &mut self,
        c: &Chunk,
        mut pc: usize,
        end: usize,
        args: &[Term],
        receiver: Value,
        depth: u8,
        mut outer: Option<&mut Frame<'_>>,
    ) -> Option<Term> {
        use Op::*;
        let ops = c.jit_ops();
        let mut stack = Vec::<Term>::new();
        while pc < end {
            self.steps = self.steps.checked_sub(1)?;
            let op = ops[pc];
            pc += 1;
            let load = |s: u16, frame: Option<&Frame<'_>>| -> Option<Term> {
                if let Some(frame) = frame {
                    frame.load(s)
                } else {
                    args.get(s as usize).cloned()
                }
            };
            let item = match op {
                LoadLocal(s) if outer.as_ref().is_some_and(|fr| fr.index == s) => {
                    let fr = outer.as_ref()?;
                    let [Const(k), op @ (Mod | BitAnd)] = ops.get(pc..pc + 2)? else {
                        return None;
                    };
                    let m = usize::try_from(literal(c, *k)?).ok()?;
                    let period = match op {
                        Mod if (1..=64).contains(&m) => m,
                        BitAnd if m < 64 => (m + 1).next_power_of_two(),
                        _ => return None,
                    };
                    let prior = self.stride;
                    self.stride = (prior..=64).step_by(prior).find(|n| n % period == 0)?;
                    pc += 2;
                    let n = if matches!(op, Mod) {
                        fr.at % m
                    } else {
                        fr.at & m
                    };
                    Term::Data(Value::Num(n as f64))
                }
                LoadLocal(s) => load(s, outer.as_deref())?,
                Tdz(s) => {
                    let fr = outer.as_mut()?;
                    if s == fr.index
                        || s == fr.total
                        || fr.temps.iter().any(|t| t.0 == s)
                        || fr.seen.borrow().contains(&s)
                    {
                        return None;
                    }
                    fr.temps.push((s, None));
                    continue;
                }
                StoreLocal(s) => {
                    let fr = outer.as_mut()?;
                    let dest = fr.temps.iter_mut().find(|t| t.0 == s)?;
                    dest.1 = Some(stack.pop()?.value()?);
                    continue;
                }
                Const(k) => Term::Data(Value::Num(literal(c, k)? as f64)),
                Dup => stack.last()?.clone(),
                Pop => {
                    stack.pop()?;
                    continue;
                }
                GetProp(n, _) => self.property(stack.pop()?.value()?, c.jit_name(n))?,
                GetPropLocal(s, n, _) => {
                    self.property(load(s, outer.as_deref())?.value()?, c.jit_name(n))?
                }
                GetPropThis(n, _) => self.property(receiver.clone(), c.jit_name(n))?,
                GetMethod(n, _) => self.property(stack.last()?.clone().value()?, c.jit_name(n))?,
                GetElem => {
                    let index = u32::try_from(stack.pop()?.constant()?).ok()?;
                    let value = stack.pop()?.value()?;
                    let a = value.as_obj()?;
                    let b = a.try_borrow().ok()?;
                    if !b.ic_plain.get()
                        || !matches!(b.exotic, Exotic::Array)
                        || !self.interp.ordinary_get_ptr(Rc::as_ptr(a) as usize)
                    {
                        return None;
                    }
                    let p = b.props.get_index(index)?;
                    if p.accessor() {
                        return None;
                    }
                    Term::Data(p.value())
                }
                AppendProp(name, _) => {
                    let add = stack.pop()?.constant()?;
                    let Term::Field(id, old) = stack.pop()? else {
                        return None;
                    };
                    let dest = stack.pop()?.value()?;
                    let f = &mut self.fields[id];
                    if f.key != c.jit_name(name)
                        || !Rc::ptr_eq(dest.as_obj()?, &f.obj)
                        || old != f.current
                        || !f.obj.try_borrow().ok()?.props.get(&f.key)?.writable()
                    {
                        return None;
                    }
                    f.current = old.checked_add(add)?;
                    if f.current > MAX {
                        return None;
                    }
                    continue;
                }
                Add => {
                    let (x, mut ids) = stack.pop()?.number()?;
                    let (y, other) = stack.pop()?.number()?;
                    let n = x.checked_add(y)?;
                    if n > MAX || ids.len() + other.len() > 32 {
                        return None;
                    }
                    ids.extend(other);
                    Term::Number(n, ids)
                }
                JumpIfFalse(t) => {
                    let Value::Bool(test) = stack.pop()?.value()? else {
                        return None;
                    };
                    if !test {
                        if (t as usize) < pc || t as usize > end {
                            return None;
                        }
                        pc = t as usize;
                    }
                    continue;
                }
                Jump(t) if t as usize >= pc && t as usize <= end => {
                    pc = t as usize;
                    continue;
                }
                LoadNameForCall(_, cache) if depth == 0 => {
                    stack.push(Term::Data(Value::Undefined));
                    Term::Data(c.name_ic_hit(self.interp, self.env, cache)?)
                }
                InlineGuard(_, t)
                    if t as usize >= pc
                        && (t as usize) < end
                        && matches!(ops[t as usize], CallWithThis(..)) =>
                {
                    // Use the ordinary path and validate the actual target instead.
                    pc = t as usize;
                    continue;
                }
                CallWithThis(argc, _) => {
                    let at = stack.len().checked_sub(argc as usize + 2)?;
                    let result = self.call(
                        stack[at].clone().value()?,
                        stack[at + 1].clone().value()?,
                        &stack[at + 2..],
                        depth + 1,
                    )?;
                    stack.truncate(at);
                    result
                }
                Return if depth != 0 => return stack.pop(),
                ReturnUndef if depth != 0 => return Some(Term::Data(Value::Undefined)),
                _ => return None,
            };
            stack.push(item);
        }
        if depth != 0 || pc != end || stack.len() != 2 {
            return None;
        }
        let term = stack.pop()?;
        if !matches!(stack.pop(), Some(Term::Sum)) {
            return None;
        }
        Some(term)
    }
}
struct Frame<'a> {
    index: u16,
    total: u16,
    at: usize,
    slots: &'a [Value],
    temps: Vec<(u16, Option<Value>)>,
    seen: std::cell::RefCell<Vec<u16>>,
}
impl Frame<'_> {
    fn load(&self, s: u16) -> Option<Term> {
        if s == self.total {
            return Some(Term::Sum);
        }
        if s == self.index {
            return None;
        }
        if let Some((_, v)) = self.temps.iter().find(|t| t.0 == s) {
            return Some(Term::Data(v.clone()?));
        }
        self.seen.borrow_mut().push(s);
        let v = self.slots.get(s as usize)?;
        if matches!(v, Value::Empty) {
            return None;
        }
        Some(Term::Data(v.clone()))
    }
}

fn advance(
    interp: &Interp,
    env: &Env,
    c: &Chunk,
    slots: &mut [Value],
    head: usize,
    jump: usize,
) -> Option<()> {
    use Op::*;
    let [LoadLocal(index), bound, Lt, JumpIfFalse(exit), body @ .., Add, StoreLocal(total), UpdateLocal(i, UpdKind::IncDiscard)] =
        c.jit_ops().get(head..jump)?
    else {
        return None;
    };
    if index != i
        || index == total
        || *exit as usize != jump + 1
        || interp.multi_realm()
        || interp.depth + 5 >= MAX_EVAL_DEPTH
        || interp.constructing
    {
        return None;
    }
    let num = |s: u16| natural(slots.get(s as usize)?.as_num_opt()?);
    let at = num(*index)? as usize;
    let initial = num(*total)?;
    let end = match bound {
        Const(k) => literal(c, *k)? as usize,
        LoadLocal(s)
            if s != index
                && s != total
                && !body
                    .iter()
                    .any(|op| matches!(op,StoreLocal(k)|Tdz(k) if k==s)) =>
        {
            num(*s)? as usize
        }
        _ => return None,
    };
    if at > i32::MAX as usize || end > i32::MAX as usize || end.saturating_sub(at) < 256 {
        return None;
    }
    let mut period = Period {
        interp,
        env,
        fields: vec![],
        sum: 0,
        stride: 1,
        steps: 8192,
    };
    let mut temps = Vec::<(u16, Option<Value>)>::new();
    let mut count = 0;
    loop {
        let mut frame = Frame {
            index: *index,
            total: *total,
            at: at + count,
            slots,
            temps: vec![],
            seen: Default::default(),
        };
        let result = period.execute(
            c,
            head + 4,
            jump - 3,
            &[],
            Value::Undefined,
            0,
            Some(&mut frame),
        )?;
        let (amount, reads) = result.number()?;
        period.sum = period.sum.checked_add(amount)?;
        for id in reads {
            period.fields[id].reads += 1;
        }
        if count != 0
            && !frame
                .temps
                .iter()
                .map(|t| t.0)
                .eq(temps.iter().map(|t| t.0))
        {
            return None;
        }
        if frame
            .temps
            .iter()
            .any(|(slot, v)| v.is_none() || *slot as usize >= slots.len())
        {
            return None;
        }
        temps = frame.temps;
        count += 1;
        if count == period.stride {
            break;
        }
    }
    // Every term and increment is a nonnegative integer. Bounding the
    // endpoints thus proves exact binary64 addition at every intermediate
    // step. Keep the unaligned suffix and all interrupt handling ordinary.
    let repetitions = ((end - at) / count) as u64;
    let mut slope = 0u64;
    for f in &period.fields {
        let delta = f.current - f.initial;
        let final_value = f.initial.checked_add(delta.checked_mul(repetitions)?)?;
        if final_value > MAX {
            return None;
        }
        slope = slope.checked_add(delta.checked_mul(f.reads)?)?;
    }
    let triangular = repetitions * (repetitions - 1) / 2;
    let sum = initial
        .checked_add(period.sum.checked_mul(repetitions)?)?
        .checked_add(slope.checked_mul(triangular)?)?;
    if sum > MAX || interp.is_interrupted() {
        return None;
    }
    // No calls, re-entry or property changes since verifying the data slots.
    for f in period.fields {
        if f.current == f.initial {
            continue;
        }
        let n = f.initial + (f.current - f.initial) * repetitions;
        f.obj
            .borrow_mut()
            .props
            .get_mut(&f.key)
            .unwrap()
            .set_value(Value::Num(n as f64));
    }
    for (s, value) in temps {
        slots[s as usize] = value.unwrap();
    }
    slots[*total as usize] = Value::Num(sum as f64);
    slots[*index as usize] = Value::Num((at + count * repetitions as usize) as f64);
    Some(())
}
kernel! {
unsafe fn run(ctx:&JitCtx,head:u32,jump:u32) {
    if ctx.env_raw.is_null() || ctx.slots_packed || ctx.opstat_enabled || ctx.callstat_enabled {return;}
    // The executing activation owns both this environment and the frame.
    let env=ManuallyDrop::new(Rc::from_raw(ctx.env_raw.cast()));
    let slots=std::slice::from_raw_parts_mut(ctx.slots,ctx.n_slots);
    #[cfg(feature = "embed")]
    if crate::bytecode::text_index::reduce(&*ctx.interp,&*ctx.chunk,&env,slots,head as usize,jump as usize).is_some(){return;}
    let _=advance(&*ctx.interp,&env,&*ctx.chunk,slots,head as usize,jump as usize);
}
}
