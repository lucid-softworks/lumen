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
        && repeated_arguments(ops)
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
                    | Op::Not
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

// Avoid adding a helper call to every node of a recursive constructor
// when its calls compute different arguments. This is a cost heuristic:
// constants and callees can differ. Eval still proves actual reuse and
// checks every binding before publishing a result.
fn repeated_arguments(ops: &[Op]) -> bool {
    let mut calls: Vec<&[Op]> = Vec::new();
    let mut start = None;
    for (pc, op) in ops.iter().enumerate() {
        match op {
            Op::LoadNameForCall(..) => start = Some(pc + 1),
            Op::CallWithThis(..) => {
                let Some(begin) = start.take() else { continue };
                let args = &ops[begin..pc];
                if calls.iter().any(|previous| {
                    previous.len() == args.len()
                        && previous.iter().zip(args).all(|(a, b)| match (a, b) {
                            (Op::LoadLocal(x), Op::LoadLocal(y)) => x == y,
                            _ => std::mem::discriminant(a) == std::mem::discriminant(b),
                        })
                }) {
                    return true;
                }
                calls.push(args);
            }
            _ => {}
        }
    }
    false
}

// Strings are dynamic inputs. They never control branches or enter
// numeric operations. Compute concatenations once per invocation and
// give that invocation's objects their own immutable string table.
enum Text {
    Input(usize),
    Constant(LStr),
    Join(usize, usize),
}

// Prove a bound on every intermediate before postponing any joins.
// This keeps string length exceptions on the normal execution path.
const MAX_INPUT: usize = 1024;
fn bounded(recipe: &[Text]) -> bool {
    let mut sizes: Vec<usize> = Vec::with_capacity(recipe.len());
    for text in recipe {
        let size = match text {
            Text::Input(_) => MAX_INPUT,
            Text::Constant(s) => s.len(),
            Text::Join(a, b) => sizes[*a] + sizes[*b],
        };
        if size > 4096 {
            return false;
        }
        sizes.push(size);
    }
    true
}

pub(crate) struct Strings {
    inputs: [Option<LStr>; 6],
    recipe: Rc<[Text]>,
    ready: std::cell::OnceCell<Vec<LStr>>,
}

impl Strings {
    pub(crate) fn get(&self, index: usize) -> LStr {
        self.ready.get_or_init(|| {
            let mut values: Vec<LStr> = Vec::with_capacity(self.recipe.len());
            for op in self.recipe.iter() {
                values.push(match op {
                    Text::Input(n) => self.inputs[*n].as_ref().unwrap().clone(),
                    Text::Constant(s) => s.clone(),
                    Text::Join(a, b) => crate::jstr::concat(&values[*a], &values[*b]).into(),
                });
            }
            values
        })[index]
            .clone()
    }
}

#[derive(Default)]
pub(super) struct Cache {
    program: std::cell::RefCell<Option<Box<Program>>>,
    retry: std::cell::Cell<u16>,
}

struct Program {
    inputs: Vec<Literal>,
    bindings: Vec<u32>,
    strings: Rc<[Text]>,
    template: Rc<LiteralObject>,
    samples: u32,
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
        let mut inputs = [const { None }; 6];
        for (slot, arg) in inputs.iter_mut().zip(args) {
            if let Value::Str(s) = arg {
                if s.len() > MAX_INPUT {
                    return None;
                }
                *slot = Some(s.clone());
            }
        }
        let strings = Rc::new(Strings {
            inputs,
            recipe: self.strings.clone(),
            ready: Default::default(),
        });
        let i = eval.interp;
        Some(Value::Obj(self.template.instantiate(
            &i.object_proto,
            &i.array_proto,
            &strings,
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
    reused: bool,
    observed: Option<Rc<std::cell::Cell<usize>>>,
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
            self.reused = true;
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
                        observed: self.observed.get_or_insert_with(Default::default).clone(),
                        depth: height,
                    })));
                }
                Op::Not => {
                    let falsy = match stack.pop()? {
                        Literal::Primitive(Value::Num(n)) => n == 0.0 || n.is_nan(),
                        Literal::Primitive(Value::Bool(b)) => !b,
                        Literal::Primitive(Value::Undefined | Value::Null) => true,
                        _ => return None,
                    };
                    stack.push(Literal::Primitive(Value::Bool(falsy)));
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
    if ctx.slots_packed
        || i.constructing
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
    // Never retry specialization in descendants of a failed outer call.
    if i.fn_frames
        .iter()
        .rev()
        .nth(1)
        .is_some_and(|caller| caller.fn_ptr == frame.fn_ptr)
    {
        return 0;
    }
    let cache = &chunk.literal_program;
    let env = std::mem::ManuallyDrop::new(Env::from_raw(ctx.env_raw.cast()));
    let mut eval = Eval {
        chunk,
        env: &env,
        interp: i,
        callee: frame.fn_ptr,
        memo: Vec::new(),
        budget: 512,
        reused: false,
        observed: None,
        bindings: Vec::new(),
        strings: Vec::new(),
    };
    let args = std::slice::from_raw_parts(ctx.slots, chunk.n_params);
    let mut cached = cache.program.borrow_mut();
    if let Some(program) = cached.as_deref_mut() {
        // Reconsider after each batch. Once most records are observed,
        // eagerly building them is cheaper than allocating wrappers and
        // repeatedly leaving native code to read them. Old trees retain
        // their own counter and cannot bias a later specialization.
        const BATCH: usize = 32;
        if program.samples == BATCH as u32 {
            program.samples = 0;
            if program.template.observed.replace(0) > program.template.nodes * BATCH / 2 {
                *cached = None;
                cache.retry.set(1024);
                return 0;
            }
        }
        if let Some(value) = program.run(&eval, args) {
            program.samples += 1;
            #[cfg(test)]
            HITS.with(|hits| hits.set(hits.get() + 1));
            ctx.ret = value;
            return 1;
        }
    }
    // Amortize failed attempts across calls with varying arguments.
    if let Some(next) = cache.retry.get().checked_sub(1) {
        cache.retry.set(next);
        return 0;
    }
    cache.retry.set(32);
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
    if !eval.reused || !bounded(&eval.strings) {
        return 0;
    }
    let program = Program {
        inputs,
        template,
        samples: 1,
        bindings: std::mem::take(&mut eval.bindings),
        strings: std::mem::take(&mut eval.strings).into(),
    };
    let Some(value) = program.run(&eval, args) else {
        return 0;
    };
    cache.retry.set(0);
    *cached = Some(Box::new(program));
    ctx.ret = value;
    1
}

#[cfg(test)]
thread_local! {
    static HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(crate) struct Recipe {
    template: Rc<LiteralObject>,
    strings: Rc<[Text]>,
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
impl Recipe {
    // The caller verifies all free function references against the global
    // binding on every entry. No name cache or JS frame is needed here.
    pub(crate) fn build(c: &Chunk, i: &Interp, n: i32) -> Option<Self> {
        if c.n_params != 2
            || !c.jit_no_activation()
            || c.uses_this()
            || !c.var_force_resets.is_empty()
            || !candidate(c.jit_ops())
        {
            return None;
        }
        let mut eval = Eval {
            chunk: c,
            env: &i.global_env,
            interp: i,
            callee: 0,
            memo: vec![],
            strings: vec![Text::Input(1)],
            bindings: vec![],
            budget: 512,
            reused: false,
            observed: None,
        };
        let template = eval.call(
            &[Literal::Primitive(Value::Num(n as f64)), Literal::Text(0)],
            0,
        )?;
        (eval.reused && bounded(&eval.strings)).then(|| Self {
            template,
            strings: eval.strings.into(),
        })
    }
    pub(crate) fn make(
        &self,
        object: &crate::value::Gc,
        array: &crate::value::Gc,
        number: f64,
    ) -> crate::value::Gc {
        let mut inputs = [const { None }; 6];
        inputs[1] = Some(Interp::format_number(number).as_str().into());
        let strings = Rc::new(Strings {
            inputs,
            recipe: self.strings.clone(),
            ready: Default::default(),
        });
        self.template.instantiate(object, array, &strings)
    }
}
