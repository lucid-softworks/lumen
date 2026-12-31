//! Inline local arrows over a dense input into integer reductions. The
//! compile-time stack represents bindings, not sampled values. Only direct
//! lexical references and initialized local slots can participate.
use super::{CapInit, Chunk, Op, UpdKind, Value};
use crate::{
    ast::{Expr, Function, Pattern, Stmt},
    interpreter::{Interp, Scope},
    value::{Exotic, Gc},
};
use std::rc::Rc;
mod kernels;
mod retained;
pub(crate) use retained::Factory;

#[derive(Clone, Copy)]
enum Binary {
    Add,
    Sub,
    Mul,
    Xor,
    And,
    Or,
}
impl Binary {
    fn parse(op: &str) -> Option<Self> {
        Some(match op {
            "+" => Self::Add,
            "-" => Self::Sub,
            "*" => Self::Mul,
            "^" => Self::Xor,
            "&" => Self::And,
            "|" => Self::Or,
            _ => return None,
        })
    }
    fn apply(self, x: i32, y: i32) -> i64 {
        match self {
            Self::Add => i64::from(x) + i64::from(y),
            Self::Sub => i64::from(x) - i64::from(y),
            Self::Mul => i64::from(x) * i64::from(y),
            Self::Xor => i64::from(x ^ y),
            Self::And => i64::from(x & y),
            Self::Or => i64::from(x | y),
        }
    }
}

// Scalar calculations run once per call, including any data-dependent
// index or loop limit. Every intermediate must fit a signed word.
#[derive(Clone, Copy)]
enum Scalar {
    Arg,
    Const(i32),
    Temp(usize),
}
enum Init {
    At(Scalar),
    Op(Binary, Scalar, Scalar),
}
type Temps = [i32; 16];
impl Scalar {
    fn get(self, x: i32, t: &Temps) -> i32 {
        match self {
            Self::Arg => x,
            Self::Const(k) => k,
            Self::Temp(j) => t[j],
        }
    }
}
#[derive(Clone)]
enum Sym {
    Scalar(Scalar),
    Array,
    Index,
    Element,
    Map(Binary, Scalar),
    Offset(Binary, Scalar, Scalar),
    Arrow(u32),
    Table(Vec<u32>),
    Select(Vec<u32>, u32),
    Dispatch(Vec<(Binary, Scalar)>, u32),
    Prefix,
    Void,
}

impl Sym {
    fn scalar(&self) -> Option<Scalar> {
        if let Self::Scalar(v) = self {
            Some(*v)
        } else {
            None
        }
    }
}
struct Builder<'a> {
    chunk: &'a Chunk,
    input: Option<u32>,
    locals: Vec<Option<Sym>>,
    captures: Vec<(&'a str, Option<Sym>, bool)>,
    init: Vec<Init>,
    stack: Vec<Sym>,
    calls: u32,
    update: Option<(Scalar, Sym)>,
    reads: Vec<&'a str>,
}
fn word(x: f64) -> Option<i32> {
    let n = x as i32;
    ((n as f64).to_bits() == x.to_bits()).then_some(n)
}
fn arrow(f: &Function) -> Option<(Option<&str>, &Stmt)> {
    if !f.is_arrow || f.is_async || f.is_generator {
        return None;
    }
    let param = match f.params.as_slice() {
        [] => None,
        [p] if !p.rest && p.default.is_none() => {
            let Pattern::Ident(name) = &p.pattern else {
                return None;
            };
            Some(name.as_str())
        }
        _ => return None,
    };
    let [stmt] = f.body.as_slice() else {
        return None;
    };
    Some((param, stmt))
}
impl<'a> Builder<'a> {
    fn temp(&mut self, init: Init) -> Option<Sym> {
        let j = self.init.len();
        if j >= 16 {
            return None;
        }
        self.init.push(init);
        Some(Sym::Scalar(Scalar::Temp(j)))
    }
    fn binary(&mut self, op: Binary, x: Sym, y: Sym) -> Option<Sym> {
        use Sym::*;
        match (x, y) {
            (Scalar(a), Scalar(b)) => self.temp(Init::Op(op, a, b)),
            (Element, Scalar(b)) => Some(Map(op, b)),
            (Map(op1, b), Scalar(c)) if matches!(op, Binary::Add) => Some(Offset(op1, b, c)),
            _ => None,
        }
    }
    fn read(&mut self, name: &str) -> Option<Sym> {
        let cap = self.captures.iter().find(|c| c.0 == name)?;
        self.reads.push(cap.0);
        cap.1.clone()
    }
    fn expr(&mut self, e: &Expr, param: Option<&str>, arg: &Sym, depth: u8) -> Option<Sym> {
        let next = depth.checked_sub(1)?;
        match e {
            Expr::Ident(name) if Some(name.as_str()) == param => Some(arg.clone()),
            Expr::Ident(name) => self.read(name.as_str()),
            Expr::Num(n) => Some(Sym::Scalar(Scalar::Const(word(*n)?))),
            Expr::Paren(e) => self.expr(e, param, arg, next),
            Expr::Binary { op, left, right } => {
                let x = self.expr(left, param, arg, next)?;
                let y = self.expr(right, param, arg, next)?;
                self.binary(Binary::parse(op)?, x, y)
            }
            _ => None,
        }
    }
    fn call(&mut self, callee: Sym, arg: Sym) -> Option<Sym> {
        self.calls += 1;
        let chunk = self.chunk;
        let f = |k: u32| arrow(&chunk.funcs[k as usize]);
        match callee {
            Sym::Arrow(k) => {
                let (param, body) = f(k)?;
                if param.is_some() == matches!(arg, Sym::Void) {
                    return None;
                }
                match body {
                    Stmt::Return(Some(e)) => self.expr(e, param, &arg, 12),
                    Stmt::Expr(Expr::Assign { op, target, value })
                        if **op == "+=" && self.update.is_none() =>
                    {
                        let Expr::Ident(name) = &**target else {
                            return None;
                        };
                        if Some(name.as_str()) == param {
                            return None;
                        }
                        let delta = self.expr(value, param, &arg, 12)?;
                        // An earlier read would use the preceding iteration's
                        // state, not a loop invariant (including in delta).
                        if self.reads.contains(&name.as_str()) {
                            return None;
                        }
                        let cap = self
                            .captures
                            .iter_mut()
                            .find(|c| c.0 == name.as_str() && c.2)?;
                        self.update = Some((cap.1.as_ref()?.scalar()?, delta));
                        cap.1 = Some(Sym::Prefix);
                        Some(Sym::Void)
                    }
                    _ => None,
                }
            }
            Sym::Select(table, mask) if matches!(arg, Sym::Index) => {
                let mut arms = Vec::new();
                for k in table {
                    let (Some(name), Stmt::Return(Some(Expr::Binary { op, left, right }))) = f(k)?
                    else {
                        return None;
                    };
                    if !matches!(&**left, Expr::Ident(n) if n.as_str() == name) {
                        return None;
                    }
                    let rhs = self.expr(right, Some(name), &arg, 12)?.scalar()?;
                    arms.push((Binary::parse(op)?, rhs));
                }
                Some(Sym::Dispatch(arms, mask))
            }
            _ => None,
        }
    }
    fn step(&mut self, op: Op, init: bool) -> Option<()> {
        let c = self.chunk;
        let v = match op {
            Op::Tdz(s) if init => {
                self.locals[s as usize] = None;
                return Some(());
            }
            Op::StoreLocal(s) if init => {
                self.locals[s as usize] = Some(self.stack.pop()?);
                return Some(());
            }
            Op::StoreCapInit(k) if init => {
                let cap = self
                    .captures
                    .iter_mut()
                    .find(|cap| cap.0 == &*c.names[k as usize])?;
                if cap.1.is_some() {
                    return None;
                }
                cap.1 = Some(self.stack.pop()?);
                return Some(());
            }
            Op::LoadLocal(s) => self.locals[s as usize].clone()?,
            Op::LoadCap(k) => self.read(&c.names[k as usize])?,
            Op::LoadName(k, _) => {
                if self.input.replace(k).is_some_and(|n| n != k) {
                    return None;
                }
                Sym::Array
            }
            Op::Const(k) => {
                let Value::Num(n) = c.consts[k as usize] else {
                    return None;
                };
                Sym::Scalar(Scalar::Const(word(n)?))
            }
            Op::MakeClosure(k, _) if init => Sym::Arrow(k),
            Op::MakeArray(n) if init && n > 0 && n <= 16 => {
                let start = self.stack.len().checked_sub(n as usize)?;
                Sym::Table(
                    self.stack
                        .drain(start..)
                        .map(|s| match s {
                            Sym::Arrow(k) => Some(k),
                            _ => None,
                        })
                        .collect::<Option<_>>()?,
                )
            }
            Op::GetElem => {
                let key = self.stack.pop()?;
                match (self.stack.pop()?, key) {
                    (Sym::Array, Sym::Scalar(key)) => self.temp(Init::At(key))?,
                    (Sym::Array, Sym::Index) => Sym::Element,
                    (Sym::Table(t), Sym::Map(Binary::And, Scalar::Const(m)))
                        if (m as usize) < t.len() =>
                    {
                        Sym::Select(t, m as u32)
                    }
                    _ => return None,
                }
            }
            Op::Add | Op::Sub | Op::BitXor | Op::BitAnd | Op::BitOr => {
                let b = self.stack.pop()?;
                let a = self.stack.pop()?;
                self.binary(
                    match op {
                        Op::Add => Binary::Add,
                        Op::Sub => Binary::Sub,
                        Op::BitXor => Binary::Xor,
                        Op::BitAnd => Binary::And,
                        _ => Binary::Or,
                    },
                    a,
                    b,
                )?
            }
            Op::Call(n, _) if !init && n <= 1 => {
                let arg = if n == 1 { self.stack.pop()? } else { Sym::Void };
                let callee = self.stack.pop()?;
                self.call(callee, arg)?
            }
            Op::Pop if matches!(self.stack.pop()?, Sym::Void) => return Some(()),
            _ => return None,
        };
        self.stack.push(v);
        Some(())
    }
}

enum Kernel {
    Retained(retained::Fill),
    Sum {
        op: Binary,
        rhs: Scalar,
        offset: Scalar,
        prefix: Option<Scalar>,
    },
    Table(Vec<(Binary, Scalar)>, u32),
}

pub(crate) struct Plan {
    pub(super) input: Rc<str>,
    init: Vec<Init>,
    limit: Scalar,
    initial: Scalar,
    calls: u32,
    kernel: Kernel,
}
impl Plan {
    fn build(c: &Chunk) -> Option<Self> {
        if c.n_params != 1
            || c.rest_slot.is_some()
            || c.arguments_slot.is_some()
            || c.env_this
            || c.ops.len() > 128
        {
            return None;
        }
        let [prefix @ .., Op::Jump(head), Op::LoadLocal(sum), Op::Return, Op::ReturnUndef] =
            c.ops.as_slice()
        else {
            return None;
        };
        let (init, body) = prefix.split_at_checked(*head as usize)?;
        let [Op::LoadLocal(index), limit, Op::Lt, Op::JumpIfFalse(exit), body @ .., Op::Add, Op::StoreLocal(dst), Op::UpdateLocal(counter, UpdKind::IncDiscard)] =
            body
        else {
            return None;
        };
        if counter != index
            || sum != dst
            || sum == index
            || *exit as usize != prefix.len() + 1
            || matches!(limit, Op::LoadLocal(s) if s == sum || s == index)
            || !matches!(limit, Op::LoadLocal(_) | Op::Const(_))
        {
            return None;
        }
        if c.funcs.is_empty() {
            let Op::Const(limit) = *limit else {
                return None;
            };
            let Value::Num(count) = c.consts[limit as usize] else {
                return None;
            };
            let (fill, input, initial) =
                retained::Fill::parse(c, init, body, *index, *sum, word(count)?)?;
            return Some(Self {
                input,
                init: vec![],
                limit: Scalar::Const(word(count)?),
                initial,
                calls: 0,
                kernel: Kernel::Retained(fill),
            });
        }
        let mut b = Builder {
            chunk: c,
            input: None,
            locals: vec![None; c.n_slots],
            captures: vec![],
            init: vec![],
            stack: vec![],
            calls: 0,
            update: None,
            reads: vec![],
        };
        b.locals[0] = Some(Sym::Scalar(Scalar::Arg));
        for cap in &c.cap_inits {
            match cap {
                CapInit::Param(0, name) => {
                    b.captures
                        .push((name, Some(Sym::Scalar(Scalar::Arg)), true))
                }
                CapInit::Lexical(name, is_const) => b.captures.push((name, None, !is_const)),
                CapInit::PatternParam(name) => b.captures.push((name, None, true)),
                _ => return None,
            }
        }
        for &op in init {
            b.step(op, true)?
        }
        if !b.stack.is_empty()
            || !matches!(
                b.locals[*index as usize],
                Some(Sym::Scalar(Scalar::Const(0)))
            )
        {
            return None;
        }
        b.step(*limit, true)?;
        let limit = b.stack.pop()?.scalar()?;
        let initial = b.locals[*sum as usize].take()?.scalar()?;
        b.locals[*index as usize] = Some(Sym::Index);
        b.reads.clear();
        let mut body = body;
        // A block-local alias can hold a selected arrow for this iteration.
        if let [Op::Tdz(s), rest @ ..] = body {
            if s == index
                || s == sum
                || matches!(prefix[*head as usize + 1], Op::LoadLocal(k) if k == *s)
            {
                return None;
            }
            b.locals[*s as usize] = None;
            let end = rest
                .iter()
                .position(|o| matches!(o, Op::StoreLocal(k) if k == s))?;
            for &op in &rest[..end] {
                b.step(op, false)?
            }
            let Sym::Select(t, m) = b.stack.pop()? else {
                return None;
            };
            b.locals[*s as usize] = Some(Sym::Select(t, m));
            body = &rest[end + 1..];
        }
        let mut loaded = false;
        for &op in body {
            if matches!(op, Op::LoadLocal(s) if s == *sum) && !loaded && b.stack.is_empty() {
                loaded = true;
            } else {
                b.step(op, false)?
            }
        }
        if !loaded || b.calls == 0 || b.stack.len() != 1 {
            return None;
        }
        let term = b.stack.pop()?;
        let (term, prefix) = match (term, b.update) {
            (Sym::Prefix, Some((base, delta))) => (delta, Some(base)),
            (term, None) => (term, None),
            _ => return None,
        };
        let zero = Scalar::Const(0);
        let kernel = match term {
            Sym::Map(Binary::Mul, _) | Sym::Offset(Binary::Mul, _, _) => return None,
            Sym::Element => Kernel::Sum {
                op: Binary::Add,
                rhs: zero,
                offset: zero,
                prefix,
            },
            Sym::Map(op, rhs) => Kernel::Sum {
                op,
                rhs,
                offset: zero,
                prefix,
            },
            Sym::Offset(op, rhs, offset) => Kernel::Sum {
                op,
                rhs,
                offset,
                prefix,
            },
            Sym::Dispatch(arms, mask) if prefix.is_none() => Kernel::Table(arms, mask),
            _ => return None,
        };
        Some(Self {
            input: c.names[b.input? as usize].clone(),
            init: b.init,
            limit,
            initial,
            calls: b.calls,
            kernel,
        })
    }
    /// Safety: the matched call IC is live, including its callee and environment.
    pub(crate) unsafe fn run(&self, i: &mut Interp, ic: &super::CallIc, arg: i32) -> Option<f64> {
        let scope = (*ic.env).try_borrow().ok()?;
        #[cfg(lumen_x64)]
        let input = {
            // bind_reader resolved this exact lexical name in this environment.
            // Generation guards preserve the address. Re-read the live value.
            if ic.binding.is_null() || scope.vars.generation() != ic.binding_gen {
                return None;
            }
            &*ic.binding
        };
        #[cfg(lumen_arm64)]
        let input = {
            if scope.with_obj.is_some() {
                return None;
            }
            scope.vars.get(&self.input)?
        };
        if !input.initialized || input.import_ref.is_some() {
            return None;
        }
        let array = input.value.as_obj()?;
        let a = array.try_borrow().ok()?;
        if !a.ic_plain.get() || !matches!(a.exotic, Exotic::Array) {
            return None;
        }
        let data = a.props.int_slice()?;
        let mut t = [0; 16];
        for (j, init) in self.init.iter().enumerate() {
            t[j] = match *init {
                Init::At(s) => *data.get(s.get(arg, &t) as usize)? as i32,
                Init::Op(op, x, y) => {
                    i32::try_from(op.apply(x.get(arg, &t), y.get(arg, &t))).ok()?
                }
            };
        }
        let n = self.limit.get(arg, &t) as usize;
        if n == 0 || n > 1024 {
            return None;
        }
        if let Kernel::Retained(fill) = &self.kernel {
            let result = fill.run(i, &scope, data, arg, n, self.initial.get(arg, &t))?;
            #[cfg(test)]
            tests::HITS.set(tests::HITS.get() + 1);
            return Some(result);
        }
        let data = data.get(..n)?;
        let initial = i64::from(self.initial.get(arg, &t));
        let result = self.kernel.reduce(data, arg, &t)?;
        if !i.try_batch_calls(1 + self.calls * n as u32) {
            return None;
        }
        #[cfg(test)]
        tests::HITS.set(tests::HITS.get() + 1);
        Some((initial + result) as f64)
    }
}

fn binding<'a>(scope: &'a Scope, name: &str) -> Option<&'a Gc> {
    if scope.under_with {
        return None;
    }
    let b = scope.vars.get(name)?;
    if !b.initialized || b.import_ref.is_some() {
        return None;
    }
    b.value.as_obj()
}

impl Chunk {
    pub(crate) fn closure_loop(&self) -> Option<&Plan> {
        self.closure_loop
            .get_or_init(|| Plan::build(self).map(Box::new))
            .as_deref()
    }
}

#[cfg(test)]
mod tests;
