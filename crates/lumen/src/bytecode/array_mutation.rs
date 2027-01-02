//! Batch numeric mutations at a counted loop header. The receiver need not
//! be private: execution is non-reentrant and commits to the original object.
//! On any miss the ordinary loop sees the original locals and array.
use super::{array_fold, Chunk, Interp, Op, UpdKind, Value};
use crate::{interpreter::MAX_ARRAY_OP_LEN, jit::JitCtx, value::Exotic};
use std::{collections::VecDeque, rc::Rc};

#[cfg(test)]
mod tests;

#[cfg(test)]
thread_local! { pub(super) static HITS: std::cell::Cell<usize> = const {std::cell::Cell::new(0)}; }

pub(crate) fn candidate(ops: &[Op]) -> bool {
    ops.len() <= 96
        && matches!(
            ops,
            [
                Op::LoadLocal(_),
                Op::Const(_) | Op::LoadLocal(_),
                Op::Lt,
                Op::JumpIfFalse(_),
                ..,
                Op::UpdateLocal(_, UpdKind::IncDiscard)
            ]
        )
        && ops.iter().any(|op| matches!(op, Op::GetMethod(..)))
}

type Reg = u8;

enum Action {
    Add(Reg, Reg),
    Sub(Reg, Reg),
    Mul(Reg, Reg),
    Div(Reg, Reg),
    Push(Reg),
    Unshift(Reg),
    Pop,
    Shift,
    Read(Reg),
    Replace(Reg, Reg, Reg),
    Copy(Reg),
}

enum Operand {
    Receiver,
    Number(Reg),
    Method(&'static str),
}

pub(super) struct Plan {
    head: usize,
    array: u16,
    limit: Reg,
    locals: Vec<u16>,
    constants: Vec<(Reg, f64)>,
    methods: Vec<(&'static str, &'static str)>,
    calls: u32,
    code: Vec<(Reg, Action)>,
}

impl Plan {
    // Lower the operand stack once. Method tokens never become JS values,
    // and only numeric registers can be written to frame slots.
    fn build(chunk: &Chunk, head: usize, jump: usize) -> Option<Self> {
        let ops = chunk.ops.get(head..jump)?;
        if !candidate(ops) {
            return None;
        }
        let [Op::LoadLocal(counter), limit, _, Op::JumpIfFalse(exit), body @ .., Op::UpdateLocal(index, _)] =
            ops
        else {
            return None;
        };
        if counter != index || *exit as usize != jump + 1 {
            return None;
        }
        // Register zero is the induction variable. Each bytecode op adds at
        // most one local and one temporary, bounded by candidate().
        let mut locals = vec![*counter];
        for op in ops {
            if let Op::LoadLocal(s) | Op::StoreLocal(s) | Op::GetElemLocal(s) = op {
                if !locals.contains(s) {
                    locals.push(*s);
                }
            }
        }
        let array = body.windows(2).find_map(|pair| match pair {
            [Op::LoadLocal(s), Op::GetMethod(..)] => Some(*s),
            _ => None,
        })?;
        if array == *counter {
            return None;
        }
        locals.retain(|&s| s != array);
        let local = |s| locals.iter().position(|&x| x == s).map(|i| i as Reg);
        let mut next = locals.len() as Reg;
        let mut constants = Vec::new();
        let mut constant = |k: u32, r| {
            let n = chunk.consts[k as usize].as_num_opt()?;
            constants.push((r, n));
            Some(r)
        };
        let limit = match *limit {
            Op::LoadLocal(s) => local(s)?,
            Op::Const(k) => {
                next += 1;
                constant(k, next - 1)?
            }
            _ => return None,
        };
        let mut methods = Vec::new();
        let mut calls = 0;
        let mut code = Vec::new();
        let mut stack = Vec::new();
        let pop = |stack: &mut Vec<Operand>| match stack.pop()? {
            Operand::Number(r) => Some(r),
            _ => None,
        };
        let mut iter = body.iter();
        while let Some(&op) = iter.next() {
            let action = match op {
                Op::LoadLocal(s) if s == array => {
                    stack.push(Operand::Receiver);
                    continue;
                }
                Op::GetMethod(key, _) => {
                    let Operand::Receiver = stack.pop()? else {
                        return None;
                    };
                    let &method = array_fold::METHODS
                        .iter()
                        .find(|m| m.0 == chunk.jit_name(key))?;
                    if !methods.contains(&method) {
                        methods.push(method);
                    }
                    stack.push(Operand::Method(method.0));
                    continue;
                }
                Op::LoadLocal(s) => {
                    stack.push(Operand::Number(local(s)?));
                    continue;
                }
                Op::Const(k) => {
                    stack.push(Operand::Number(constant(k, next)?));
                    next += 1;
                    continue;
                }
                Op::StoreLocal(s) => {
                    let src = pop(&mut stack)?;
                    let dst = local(s)?;
                    // A store must not change a live stack operand or the trip count.
                    if !stack.is_empty() || dst == 0 || dst == limit {
                        return None;
                    }
                    code.push((dst, Action::Copy(src)));
                    continue;
                }
                Op::Pop => {
                    pop(&mut stack)?;
                    continue;
                }
                Op::Add | Op::Sub | Op::Mul | Op::Div => {
                    let rhs = pop(&mut stack)?;
                    let lhs = pop(&mut stack)?;
                    match op {
                        Op::Add => Action::Add(lhs, rhs),
                        Op::Sub => Action::Sub(lhs, rhs),
                        Op::Mul => Action::Mul(lhs, rhs),
                        _ => Action::Div(lhs, rhs),
                    }
                }
                Op::GetElem => {
                    let idx = pop(&mut stack)?;
                    let Operand::Receiver = stack.pop()? else {
                        return None;
                    };
                    Action::Read(idx)
                }
                Op::GetElemLocal(s) if s == array => Action::Read(pop(&mut stack)?),
                Op::CallWithThis(argc, _) => {
                    let at = stack.len().checked_sub(argc as usize + 1)?;
                    use Operand::{Method, Number};
                    calls += 1;
                    let action = match &stack[at..] {
                        [Method("push"), Number(x)] => Action::Push(*x),
                        [Method("unshift"), Number(x)] => Action::Unshift(*x),
                        [Method("pop")] => Action::Pop,
                        [Method("shift")] => Action::Shift,
                        [Method("splice"), Number(start), Number(count), Number(x)] => {
                            // The deleted array can only escape through its first element.
                            let (Some(Op::Const(k)), Some(Op::GetElem)) =
                                (iter.next(), iter.next())
                            else {
                                return None;
                            };
                            if chunk.consts[*k as usize].as_num_opt()? != 0.0 {
                                return None;
                            }
                            calls += 1; // species getter
                            Action::Replace(*start, *count, *x)
                        }
                        _ => return None,
                    };
                    stack.truncate(at);
                    action
                }
                _ => return None,
            };
            code.push((next, action));
            stack.push(Operand::Number(next));
            next += 1;
        }
        if !stack.is_empty() || calls == 0 {
            return None;
        }
        Some(Self {
            head,
            array,
            limit,
            locals,
            constants,
            methods,
            calls,
            code,
        })
    }

    fn apply(&self, i: &mut Interp, slots: &mut [Value]) -> Option<()> {
        if i.multi_realm()
            || i.is_interrupted()
            || !i.array_prototypes_unshadowed()
            || i.depth + 3 >= crate::interpreter::MAX_EVAL_DEPTH
            || super::jit_callstat_enabled()
        {
            return None;
        }
        let mut regs = [0.0; 256];
        for (r, &s) in self.locals.iter().enumerate() {
            regs[r] = slots[s as usize].as_num_opt()?;
        }
        for &(r, n) in &self.constants {
            regs[r as usize] = n;
        }
        let start = regs[0];
        let limit = regs[self.limit as usize];
        let trips = limit - start;
        if start != start as i32 as f64
            || limit != limit as i32 as f64
            || !(1.0..=4096.0).contains(&trips)
        {
            return None;
        }
        let obj = slots[self.array as usize].as_obj()?;
        if !i.ordinary_get_ptr(Rc::as_ptr(obj) as usize) {
            return None;
        }
        for &(name, key) in &self.methods {
            if !Rc::ptr_eq(
                &array_fold::own(&i.array_proto, name)?,
                i.extra_protos.get(key)?,
            ) {
                return None;
            }
            if name == "splice" {
                array_fold::default_species(i, obj)?;
            }
        }
        let mut b = obj.try_borrow_mut().ok()?;
        if !matches!(b.exotic, Exotic::Array)
            || !b.ic_plain.get()
            || !b.extensible
            || !Rc::ptr_eq(b.proto.as_ref()?, &i.array_proto)
            || !b.props.eager_storage()
            || self.methods.iter().any(|(name, _)| b.props.contains(name))
        {
            return None;
        }
        let len = b.props.length_property()?.value().as_num_opt()? as usize;
        if len > MAX_ARRAY_OP_LEN {
            return None;
        }
        let mut data = VecDeque::with_capacity(len + 1);
        if let Some(nums) = b.props.numeric_prefix(len) {
            data.extend(nums);
        } else if !b.props.all_indexed_data(len, |_, p| {
            let Value::Num(n) = p.value() else {
                return false;
            };
            data.push_back(n);
            true
        }) {
            return None;
        }
        for _ in 0..trips as u32 {
            for &(dst, ref action) in &self.code {
                let r = |k: Reg| regs[k as usize];
                let value = match *action {
                    Action::Copy(x) => r(x),
                    Action::Add(x, y) => r(x) + r(y),
                    Action::Sub(x, y) => r(x) - r(y),
                    Action::Mul(x, y) => r(x) * r(y),
                    Action::Div(x, y) => r(x) / r(y),
                    Action::Shift => data.pop_front()?,
                    Action::Pop => data.pop_back()?,
                    Action::Push(x) | Action::Unshift(x) => {
                        if data.len() >= MAX_ARRAY_OP_LEN {
                            return None;
                        }
                        if matches!(action, Action::Push(_)) {
                            data.push_back(r(x))
                        } else {
                            data.push_front(r(x))
                        }
                        data.len() as f64
                    }
                    Action::Read(k) => {
                        let idx = r(k) as usize;
                        if idx as f64 != r(k) {
                            return None;
                        }
                        *data.get(idx)?
                    }
                    Action::Replace(k, count, x) => {
                        if r(count) != 1.0 {
                            return None;
                        }
                        let idx = r(k) as usize;
                        if idx as f64 != r(k) {
                            return None;
                        }
                        std::mem::replace(data.get_mut(idx)?, r(x))
                    }
                };
                regs[dst as usize] = value;
            }
            regs[0] += 1.0;
        }
        if !i.try_batch_calls(self.calls * trips as u32) {
            return None;
        }
        // splice_dense proves writable length and default descriptors across
        // the entire original array before it makes the first visible change.
        b.props
            .splice_dense(len, 0, len, data.into_iter().map(Value::Num))?;
        drop(b);
        for (r, &s) in self.locals.iter().enumerate() {
            slots[s as usize] = Value::Num(regs[r]);
        }
        #[cfg(test)]
        HITS.set(HITS.get() + 1);
        Some(())
    }
}

crate::jit::kernels::kernel! {
// The template calls this on fallthrough only. Both success and failure
// resume at the ordinary loop test, which reads the updated counter.
pub(crate) unsafe fn run(ctx: &mut JitCtx, head: u64, _jump: u32) {
    if ctx.opstat_enabled {
        return;
    }
    let chunk = &*ctx.chunk;
    let plans = chunk.mutation_loops.get_or_init(|| {
        chunk.ops.iter().enumerate().filter_map(|(pc, op)| {
            let Op::Jump(h) = *op else { return None };
            Plan::build(chunk, h as usize, pc)
        }).collect()
    });
    let Some(plan) = plans.iter().find(|p| p.head == head as usize) else { return };
    let packed = ctx.slots_packed;
    if packed {
        ctx.unpack_slots();
    }
    let slots = std::slice::from_raw_parts_mut(ctx.slots, ctx.n_slots);
    plan.apply(&mut *ctx.interp, slots);
    if packed {
        ctx.pack_slots();
    }
}
}
