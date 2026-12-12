//! Partial evaluation of pure literal factories. Work on immutable recipes
//! rather than JS objects so repeated calls can share computation without
//! sharing identity. Any unsupported operation abandons all speculation.
use super::{Chunk, Op, Value};
use crate::{
    interpreter::{Env, Interp, MAX_EVAL_DEPTH},
    jit::JitCtx,
    lstr::LStr,
    value::{Literal, LiteralObject},
};
use std::rc::Rc;

pub(crate) fn candidate(ops: &[Op]) -> bool {
    ops.len() <= 96
        && ops.iter().any(|op| matches!(op, Op::MakeObject(..)))
        && ops.iter().any(|op| matches!(op, Op::CallWithThis(..)))
        && ops.iter().all(|op| {
            matches!(
                op,
                Op::LoadLocal(_)
                    | Op::Const(_)
                    | Op::LoadNameForCall(..)
                    | Op::CallWithThis(..)
                    | Op::Add
                    | Op::Sub
                    | Op::Mul
                    | Op::EqEq
                    | Op::StrictEq
                    | Op::Gt
                    | Op::Ge
                    | Op::Lt
                    | Op::Le
                    | Op::JumpIfFalse(_)
                    | Op::Jump(_)
                    | Op::MakeConstArray(_)
                    | Op::MakeObject(..)
                    | Op::Return
                    | Op::ReturnUndef
            )
        })
}

// Strings are dynamic inputs. They never control branches or enter
// numeric operations. Compute concatenations once per invocation and
// give that invocation's objects their own immutable string table.
enum Text {
    Input(usize),
    Constant(LStr),
    Join(usize, usize),
}

pub(super) struct Program {
    inputs: Vec<Literal>,
    bindings: Vec<u32>,
    strings: Vec<Text>,
    template: Rc<LiteralObject>,
}

impl Program {
    fn run(&self, eval: &Eval<'_>, args: &[Value]) -> Option<Value> {
        if eval.interp.depth + 24 >= MAX_EVAL_DEPTH
            || !self.inputs.iter().zip(args).all(|(p, v)| match (p, v) {
                (Literal::Text(_), Value::Str(_)) => true,
                (Literal::Primitive(k), v) => same(k, v),
                _ => false,
            })
        {
            return None;
        }
        for &cache in &self.bindings {
            eval.check_call(cache)?;
        }
        let mut table: Vec<LStr> = Vec::with_capacity(self.strings.len());
        for text in &self.strings {
            table.push(match text {
                Text::Input(n) => {
                    let Value::Str(s) = &args[*n] else {
                        return None;
                    };
                    s.clone()
                }
                Text::Constant(s) => s.clone(),
                Text::Join(a, b) => {
                    let (x, y) = (&table[*a], &table[*b]);
                    if x.len().saturating_add(y.len()) > 4096 || crate::jstr::needs_join_fixup(x, y)
                    {
                        return None;
                    }
                    LStr::concat2(x, y)
                }
            });
        }
        let i = eval.interp;
        Some(Value::Obj(self.template.instantiate(
            &i.object_proto,
            &i.array_proto,
            &table.into(),
        )))
    }
}

struct Eval<'a> {
    chunk: &'a Chunk,
    env: &'a Env,
    interp: &'a Interp,
    callee: usize,
    memo: Vec<(Vec<Literal>, Rc<LiteralObject>)>,
    strings: Vec<Text>,
    bindings: Vec<u32>,
    budget: usize,
}

fn primitive(v: &Value) -> bool {
    matches!(
        v,
        Value::Num(_) | Value::Str(_) | Value::Bool(_) | Value::Null | Value::Undefined
    )
}

fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Num(a), Value::Num(b)) => a.to_bits() == b.to_bits(),
        (Value::Str(a), Value::Str(b)) => LStr::ptr_eq(a, b),
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::Null, Value::Null) | (Value::Undefined, Value::Undefined) => true,
        _ => false,
    }
}

fn binary(op: Op, a: Value, b: Value) -> Option<Value> {
    let (Value::Num(a), Value::Num(b)) = (a, b) else {
        return None;
    };
    Some(match op {
        Op::Add => Value::Num(a + b),
        Op::Sub => Value::Num(a - b),
        Op::Mul => Value::Num(a * b),
        Op::EqEq | Op::StrictEq => Value::Bool(a == b),
        Op::Gt => Value::Bool(a > b),
        Op::Ge => Value::Bool(a >= b),
        Op::Lt => Value::Bool(a < b),
        Op::Le => Value::Bool(a <= b),
        _ => return None,
    })
}

impl Eval<'_> {
    fn text(&mut self, op: Text) -> Literal {
        self.strings.push(op);
        Literal::Text(self.strings.len() - 1)
    }
    fn check_call(&self, cache: u32) -> Option<()> {
        let Value::Obj(f) = self.chunk.name_ic_hit(self.interp, self.env, cache)? else {
            return None;
        };
        (Rc::as_ptr(&f) as usize == self.callee).then_some(())
    }
    fn call(&mut self, args: &[Literal], depth: u32) -> Option<Rc<LiteralObject>> {
        if depth > 12 || self.interp.depth + depth >= MAX_EVAL_DEPTH {
            return None;
        }
        if let Some((_, hit)) = self.memo.iter().rev().find(|(old, _)| {
            old.iter().zip(args).all(|(a, b)| match (a, b) {
                (Literal::Text(x), Literal::Text(y)) => x == y,
                (Literal::Primitive(x), Literal::Primitive(y)) => same(x, y),
                _ => false,
            })
        }) {
            // A repeated subexpression may be reached from a deeper
            // caller than the invocation that computed its template.
            return (self.interp.depth + depth + hit.depth < MAX_EVAL_DEPTH).then(|| hit.clone());
        }
        let chunk = self.chunk;
        let mut stack = Vec::with_capacity(8);
        let mut pc = 0;
        loop {
            self.budget = self.budget.checked_sub(1)?;
            let op = *chunk.ops.get(pc)?;
            pc += 1;
            match op {
                Op::LoadLocal(s) => stack.push(args.get(s as usize)?.clone()),
                Op::Const(k) => {
                    let v = &chunk.consts[k as usize];
                    if !primitive(v) {
                        return None;
                    }
                    stack.push(if let Value::Str(text) = v {
                        self.text(Text::Constant(text.clone()))
                    } else {
                        Literal::Primitive(v.clone())
                    });
                }
                Op::LoadNameForCall(_, cache) => {
                    if !self.bindings.contains(&cache) {
                        self.bindings.push(cache);
                    }
                    // No JS value can be Empty. Only a direct recursive
                    // call can consume this marker, including on a memo hit.
                    stack.push(Literal::Primitive(Value::Empty));
                }
                Op::CallWithThis(n, _) if n as usize == args.len() => {
                    let base = stack.len().checked_sub(args.len())?;
                    let mut params = Vec::with_capacity(args.len());
                    for input in stack.drain(base..) {
                        if !matches!(&input, Literal::Text(_))
                            && !matches!(&input, Literal::Primitive(v) if primitive(v))
                        {
                            return None;
                        }
                        params.push(input);
                    }
                    if !matches!(stack.pop(), Some(Literal::Primitive(Value::Empty))) {
                        return None;
                    }
                    stack.push(Literal::Object(self.call(&params, depth + 1)?));
                }
                Op::MakeConstArray(t) => {
                    let template = chunk.array_templates[t as usize].instantiate_array_literal();
                    stack.push(Literal::Array(Rc::new(template)));
                }
                Op::MakeObject(start, n, t) => {
                    let shape = chunk.obj_maps.get(t as usize)?.get()?.shape();
                    let keys = &chunk.names[start as usize..start as usize + n as usize];
                    let base = stack.len().checked_sub(n as usize)?;
                    let mut fields = Vec::with_capacity(n as usize);
                    // Bound the expanded graph, including reused subtrees.
                    let mut nodes = 1;
                    let mut height = 1;

                    for (key, item) in keys.iter().zip(stack.drain(base..)) {
                        if crate::value::canonical_index(key).is_some()
                            || matches!(&**key, "length" | "prototype" | "__proto__")
                            || matches!(item, Literal::Primitive(Value::Empty))
                        {
                            return None;
                        }
                        if let Literal::Object(t) = &item {
                            nodes += t.nodes;
                            height = height.max(t.depth + 1);
                        } else {
                            nodes += 1;
                        }
                        if nodes > 2048 || height > 24 {
                            return None;
                        }
                        fields.push((key.clone(), item));
                    }
                    stack.push(Literal::Object(Rc::new(LiteralObject {
                        shape,
                        fields,
                        nodes,
                        depth: height,
                    })));
                }
                Op::JumpIfFalse(t) => {
                    let Literal::Primitive(Value::Bool(test)) = stack.pop()? else {
                        return None;
                    };
                    if !test {
                        pc = t as usize;
                    }
                }
                Op::Jump(t) => pc = t as usize,
                Op::Return if stack.len() == 1 => {
                    let Literal::Object(out) = stack.pop()? else {
                        return None;
                    };
                    self.memo.push((args.to_vec(), out.clone()));
                    return Some(out);
                }
                _ => {
                    let b = stack.pop()?;
                    let a = stack.pop()?;
                    stack.push(match (a, b) {
                        (Literal::Text(l), Literal::Text(r)) if matches!(op, Op::Add) => {
                            self.text(Text::Join(l, r))
                        }
                        (Literal::Primitive(a), Literal::Primitive(b)) => {
                            Literal::Primitive(binary(op, a, b)?)
                        }
                        _ => return None,
                    });
                }
            }
        }
    }
}

/// Try to return a fresh instance before executing the first instruction.
///
/// # Safety
/// The native caller owns a live JIT frame. Its chunk, environment and
/// initialized argument slots remain live until this entry returns.
pub(crate) unsafe extern "C" fn enter(raw: *mut JitCtx) -> usize {
    let ctx = &mut *raw;
    let i = &*ctx.interp;
    let chunk = &*ctx.chunk;
    if i.constructing
        || ctx.env_raw.is_null()
        || i.multi_realm()
        || ctx.opstat_enabled
        || ctx.callstat_enabled
        || !chunk.jit_no_activation()
        || chunk.n_params > 6
        || chunk.n_params > ctx.n_slots
        || ctx.slots.is_null()
        || !chunk.var_force_resets.is_empty()
        || chunk.uses_this()
    {
        return 0;
    }
    let Some(frame) = i.fn_frames.last() else {
        return 0;
    };
    let env = std::mem::ManuallyDrop::new(Env::from_raw(ctx.env_raw.cast()));
    let mut eval = Eval {
        chunk,
        env: &env,
        interp: i,
        callee: frame.fn_ptr,
        memo: Vec::new(),
        budget: 512,
        bindings: Vec::new(),
        strings: Vec::new(),
    };
    let args = std::slice::from_raw_parts(ctx.slots, chunk.n_params);
    if let Some(program) = chunk.literal_program.borrow().as_deref() {
        if let Some(value) = program.run(&eval, args) {
            #[cfg(test)]
            HITS.with(|hits| hits.set(hits.get() + 1));
            ctx.ret = value;
            return 1;
        }
    }
    let mut inputs = Vec::with_capacity(args.len());
    for (idx, v) in args.iter().enumerate() {
        if !primitive(v) {
            return 0;
        }
        inputs.push(if matches!(v, Value::Str(_)) {
            eval.text(Text::Input(idx))
        } else {
            Literal::Primitive(v.clone())
        });
    }
    let Some(template) = eval.call(&inputs, 0) else {
        return 0;
    };
    let program = Program {
        inputs,
        template,
        bindings: std::mem::take(&mut eval.bindings),
        strings: std::mem::take(&mut eval.strings),
    };
    let Some(value) = program.run(&eval, args) else {
        return 0;
    };
    *chunk.literal_program.borrow_mut() = Some(Box::new(program));
    ctx.ret = value;
    1
}

#[cfg(test)]
thread_local! {
    static HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests;
