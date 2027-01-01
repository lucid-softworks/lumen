//! Vectorize side-effect-free expressions in numeric loops. A local array
//! is a length and an element description. Records are just field-to-slot
//! mappings. Only numeric slots can be written back to the enclosing scope.
//! No callback, iterator, or intermediate value may escape the region.
use super::*;
use crate::bytecode::array_fold;

enum Slot<'a> {
    Scalar(f64),
    Column(Vec<f64>),
    Record(Vec<(&'a str, usize)>),
    Array { len: usize, item: usize },
}

impl Slot<'_> {
    fn field(&self, key: &str) -> Option<usize> {
        let Self::Record(fields) = self else {
            return None;
        };
        fields.iter().rev().find(|(k, _)| *k == key).map(|x| x.1)
    }
    fn scalar(&self) -> Option<f64> {
        if let Self::Scalar(x) = self {
            Some(*x)
        } else {
            None
        }
    }
}

enum Step {
    Binary(usize, Op, usize, usize),
    Store(usize, Op, usize),
    Fold(usize, Op, usize, usize),
}

struct Region<'i, 'a> {
    i: &'i Interp,
    env: &'a Env,
    slots: Vec<Slot<'a>>,
    // A reserved lexical name shadows outer bindings even before initialization.
    bindings: Vec<(&'a str, Option<usize>)>,
    locals: Vec<&'a str>,
    outputs: Vec<(&'a str, Env, usize)>,
    steps: Vec<Step>,
    work: usize,
}

impl<'a> Region<'_, 'a> {
    fn slot(&mut self, value: Slot<'a>) -> usize {
        let k = self.slots.len();
        self.slots.push(value);
        k
    }

    fn lookup(&mut self, name: &'a str) -> Option<usize> {
        if let Some((_, k)) = self.bindings.iter().rev().find(|(n, _)| *n == name) {
            return *k;
        }
        let mut env = self.env.clone();
        let value = loop {
            let next = {
                let scope = env.try_borrow().ok()?;
                if scope.under_with {
                    return None;
                }
                if let Some(b) = scope.vars.get(name) {
                    if !b.initialized || b.import_ref.is_some() {
                        return None;
                    }
                    break b.value.clone();
                }
                scope.parent.clone()?
            };
            env = next;
        };
        let k = match value {
            Value::Num(x) => self.slot(Slot::Scalar(x)),
            Value::Obj(array) => {
                let values = array_fold::numeric_input(self.i, &array)?;
                let len = values.len();
                let item = self.slot(Slot::Column(values));
                self.slot(Slot::Array { len, item })
            }
            _ => return None,
        };
        self.bindings.insert(0, (name, Some(k)));
        Some(k)
    }

    fn target(&mut self, name: &'a str) -> Option<usize> {
        if self.locals.contains(&name) {
            return None;
        }
        let k = self.lookup(name)?;
        self.slots[k].scalar()?;
        if !self.outputs.iter().any(|o| o.2 == k) {
            let scope = self.i.plain_binding_scope(name, self.env)?;
            if Rc::ptr_eq(&scope, self.env) {
                return None;
            }
            self.outputs.push((name, scope, k));
        }
        Some(k)
    }

    fn expr(&mut self, e: &'a Expr, depth: u8, lane: bool) -> Option<usize> {
        if self.slots.len() > 256 || self.work > 1 << 16 {
            return None;
        }
        let d = depth.checked_sub(1)?;
        match e {
            Expr::Paren(inner) => self.expr(inner, d, lane),
            Expr::Ident(n) => {
                let k = self.lookup(n)?;
                // Snapshot scalar reads. A later assignment must not
                // retroactively change a record field or captured value.
                if self.slots[k].scalar().is_some() {
                    let copy = self.slot(Slot::Scalar(0.));
                    self.steps.push(Step::Store(copy, Op::Copy, k));
                    Some(copy)
                } else {
                    Some(k)
                }
            }
            Expr::Num(x) => Some(self.slot(Slot::Scalar(*x))),
            Expr::Binary { op, left, right } => {
                let op = Op::parse(op)?;
                let a = self.expr(left, d, lane)?;
                let b = self.expr(right, d, lane)?;
                let value = match (&self.slots[a], &self.slots[b]) {
                    (Slot::Scalar(_), Slot::Scalar(_)) => Slot::Scalar(0.),
                    (Slot::Column(x), Slot::Scalar(_)) | (Slot::Scalar(_), Slot::Column(x)) => {
                        Slot::Column(vec![0.; x.len()])
                    }
                    (Slot::Column(x), Slot::Column(y)) if x.len() == y.len() => {
                        Slot::Column(vec![0.; x.len()])
                    }
                    _ => return None,
                };
                if let Slot::Column(x) = &value {
                    self.work += x.len()
                }
                let k = self.slot(value);
                self.steps.push(Step::Binary(k, op, a, b));
                Some(k)
            }
            Expr::Object(props) => {
                let mut fields = Vec::new();
                for p in props {
                    let PropDef::KeyValue { key, value } = p else {
                        return None;
                    };
                    let name = match key {
                        PropKey::Ident(n) => n.as_str(),
                        PropKey::Str(n) => &**n,
                        _ => return None,
                    };
                    if name == "__proto__" {
                        return None;
                    }
                    fields.push((name, self.expr(value, d, lane)?));
                }
                Some(self.slot(Slot::Record(fields)))
            }
            Expr::Member {
                obj,
                prop,
                optional: false,
                ..
            } => {
                if prop.starts_with('#') {
                    return None;
                }
                let k = self.expr(obj, d, lane)?;
                if let Slot::Array { len, .. } = self.slots[k] {
                    return (&**prop == "length").then(|| self.slot(Slot::Scalar(len as f64)));
                }
                self.slots[k].field(prop)
            }
            Expr::Call {
                callee,
                args,
                optional: false,
            } if !lane => {
                let Expr::Member {
                    obj,
                    prop,
                    optional: false,
                    ..
                } = &**callee
                else {
                    return None;
                };
                let [ArrayElem::Item(Expr::Func(f))] = &**args else {
                    return None;
                };
                if &**prop != "map" || !f.is_arrow || f.is_async || f.is_generator {
                    return None;
                }
                let [Param {
                    pattern: Pattern::Ident(name),
                    rest: false,
                    default: None,
                    ..
                }] = f.params.as_slice()
                else {
                    return None;
                };
                let [Stmt::Return(Some(body))] = f.body.as_slice() else {
                    return None;
                };
                let src = self.expr(obj, d, false)?;
                let Slot::Array { len, item } = self.slots[src] else {
                    return None;
                };
                self.work += len;
                self.bindings.push((name, Some(item)));
                let item = self.expr(body, d, true)?;
                self.bindings.pop();
                Some(self.slot(Slot::Array { len, item }))
            }
            _ => None,
        }
    }

    fn statement(&mut self, stmt: &'a Stmt) -> Option<Option<usize>> {
        match stmt {
            Stmt::VarDecl {
                kind: DeclKind::Const,
                decls,
            } => {
                for (pat, value) in decls {
                    let Pattern::Ident(name) = pat else {
                        return None;
                    };
                    let k = self.expr(value.as_ref()?, 32, false)?;
                    self.bindings.iter_mut().find(|(n, _)| *n == name)?.1 = Some(k);
                }
                Some(None)
            }
            Stmt::Expr(Expr::Assign { op, target, value }) => {
                let Expr::Ident(name) = &**target else {
                    return None;
                };
                let dst = self.target(name)?;
                let rhs = self.expr(value, 32, false)?;
                self.slots[rhs].scalar()?;
                let op = if **op == "=" {
                    Op::Copy
                } else {
                    Op::parse(op.strip_suffix('=')?)?
                };
                self.steps.push(Step::Store(dst, op, rhs));
                Some(Some(dst))
            }
            Stmt::ForInOf {
                decl: Some(DeclKind::Let | DeclKind::Const),
                left,
                right,
                of: true,
                is_await: false,
                body,
            } => {
                let Pattern::Ident(name) = &**left else {
                    return None;
                };
                let fold = Fold::parse(left, body)?;
                let dst = self.target(fold.target)?;
                self.bindings.push((name, None));
                let src = self.expr(right, 32, false)?;
                self.bindings.pop();
                let Slot::Array { len, mut item } = self.slots[src] else {
                    return None;
                };
                for field in fold.fields.iter().rev() {
                    item = self.slots[item].field(field.name)?
                }
                if !matches!(self.slots[item], Slot::Scalar(_) | Slot::Column(_)) {
                    return None;
                }
                self.work += len;
                self.steps.push(Step::Fold(dst, fold.op, item, len));
                Some(Some(dst))
            }
            _ => None,
        }
    }

    fn execute(&mut self, range: std::ops::Range<usize>) {
        let slots = &mut self.slots;
        for step in &self.steps[range] {
            match *step {
                Step::Store(dst, op, src) => {
                    slots[dst] = Slot::Scalar(
                        op.apply(slots[dst].scalar().unwrap(), slots[src].scalar().unwrap()),
                    )
                }
                Step::Fold(dst, op, src, len) => {
                    let acc = slots[dst].scalar().unwrap();
                    let value = match &slots[src] {
                        Slot::Column(v) => v.iter().fold(acc, |a, &b| op.apply(a, b)),
                        Slot::Scalar(x) => (0..len).fold(acc, |a, _| op.apply(a, *x)),
                        _ => unreachable!(),
                    };
                    slots[dst] = Slot::Scalar(value)
                }
                Step::Binary(dst, op, a, b) => {
                    let (inputs, rest) = slots.split_at_mut(dst);
                    match (&inputs[a], &inputs[b], &mut rest[0]) {
                        (Slot::Scalar(x), Slot::Scalar(y), Slot::Scalar(z)) => {
                            *z = op.apply(*x, *y)
                        }
                        (Slot::Column(x), Slot::Scalar(y), Slot::Column(z)) => {
                            for (out, &n) in z.iter_mut().zip(x) {
                                *out = op.apply(n, *y)
                            }
                        }
                        (Slot::Scalar(x), Slot::Column(y), Slot::Column(z)) => {
                            for (out, &n) in z.iter_mut().zip(y) {
                                *out = op.apply(*x, n)
                            }
                        }
                        (Slot::Column(x), Slot::Column(y), Slot::Column(z)) => {
                            for ((out, &l), &r) in z.iter_mut().zip(x).zip(y) {
                                *out = op.apply(l, r)
                            }
                        }
                        _ => unreachable!(),
                    }
                }
            }
        }
    }
}

pub(super) fn run(
    i: &mut Interp,
    env: &Env,
    test: &Expr,
    update: &Expr,
    body: &Stmt,
) -> Option<Completion> {
    let Stmt::Block(stmts) = body else {
        return None;
    };
    if i.tier != crate::bytecode::Tier::Jit
        || i.execution_control.is_some()
        || i.multi_realm()
        || i.short_circuit
        || i.depth + 4 >= MAX_EVAL_DEPTH
        || env.borrow().under_with
        || crate::bytecode::jit_opstat_enabled()
        || crate::bytecode::jit_callstat_enabled()
        || !stmts
            .iter()
            .any(|s| matches!(s, Stmt::ForInOf { .. } | Stmt::VarDecl { .. }))
    {
        return None;
    }
    let Expr::Update { op, arg, .. } = update else {
        return None;
    };
    let Expr::Ident(counter) = &**arg else {
        return None;
    };
    let delta = match **op {
        "++" => 1.,
        "--" => -1.,
        _ => return None,
    };
    // Only a fresh mutable lexical loop head may keep the counter private.
    // Writes to bindings outside this scope are committed below.
    let head = env.borrow();
    let binding = head.vars.get(counter)?;
    if !binding.mutable || !binding.initialized || head.vars.keys().count() != 1 {
        return None;
    }
    let start = binding.value.as_num_opt()?;
    drop(head);
    let Expr::Binary { op, left, right } = test else {
        return None;
    };
    let mut p = Region {
        i,
        env,
        slots: vec![Slot::Scalar(start)],
        bindings: vec![(counter, Some(0))],
        locals: vec![],
        outputs: vec![],
        steps: vec![],
        work: 0,
    };
    // The test can read variables written in the body. Run its scalar
    // instructions before each iteration, including the final failed test.
    let lhs = p.expr(left, 32, false)?;
    let rhs = p.expr(right, 32, false)?;
    p.slots[lhs].scalar()?;
    p.slots[rhs].scalar()?;
    if p.work != 0 {
        return None;
    }
    let body_start = p.steps.len();
    // Reserve block names before reading any initializers (TDZ).
    for stmt in stmts.iter() {
        if let Stmt::VarDecl { decls, .. } = stmt {
            for (pat, _) in decls {
                let Pattern::Ident(name) = pat else {
                    return None;
                };
                if p.bindings.iter().any(|(n, _)| *n == name) {
                    return None;
                }
                p.locals.push(name);
                p.bindings.push((name, None));
            }
        }
    }
    let mut result = None;
    for stmt in stmts.iter() {
        if let Some(k) = p.statement(stmt)? {
            result = Some(k)
        }
    }
    let result = result?;
    if p.work == 0 {
        return None;
    }
    // All speculative writes stay in private slots. Excessive work or
    // a pending collection can restart from the original loop state.
    let cost = p.work + p.steps.len() + 1;
    let mut budget = 1 << 18;
    let mut count = 0;
    loop {
        p.execute(0..body_start);
        let x = p.slots[lhs].scalar()?;
        let end = p.slots[rhs].scalar()?;
        let more = match **op {
            "<" => x < end,
            "<=" => x <= end,
            ">" => x > end,
            ">=" => x >= end,
            _ => return None,
        };
        if !more {
            break;
        }
        if cost > budget {
            return None;
        }
        budget -= cost;
        p.execute(body_start..p.steps.len());
        p.slots[0] = Slot::Scalar(p.slots[0].scalar()? + delta);
        count += 1;
    }
    if count == 0 {
        return Some(Ok(Value::Undefined));
    }
    let value = p.slots[result].scalar()?;
    let calls = (p.work * count) as u32;
    let Region { outputs, slots, .. } = p;
    if !i.try_batch_calls(calls) {
        return None;
    }
    if let Err(e) = i.check_interrupt() {
        return Some(Err(e));
    }
    for (name, scope, k) in outputs {
        scope.borrow_mut().vars.get_mut(name).unwrap().value =
            Value::Num(slots[k].scalar().unwrap());
    }
    #[cfg(test)]
    HITS.set(HITS.get() + 1);
    Some(Ok(Value::Num(value)))
}

#[cfg(test)]
thread_local! {
    static HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests;
