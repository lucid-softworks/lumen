//! Scalar replacement for counted loops on a private slice. Only numbers
//! cross expression boundaries. A failed read discards the private deque
//! and restarts the original function before any observable effects.
use super::*;
use std::collections::VecDeque;

pub(in crate::bytecode::array_fold) struct Loop {
    init: Scalar,
    start: i32,
    end: i32,
    body: Vec<(bool, Number)>,
    result: Number,
    calls: u32,
}

enum Number {
    Scalar(Scalar),
    Counter,
    Sum,
    Add(Box<Number>, Box<Number>),
    Read(usize),
    Pop,
    Shift,
    Push(Box<Number>),
    Unshift(Box<Number>),
    Replace(usize, Box<Number>),
}

struct Compiler<'a> {
    array: &'a str,
    arg: &'a str,
    sum: &'a str,
    counter: Option<&'a str>,
    methods: Vec<&'static str>,
    calls: u32,
    budget: usize,
}

impl Compiler<'_> {
    fn number(&mut self, e: &Expr) -> Option<Number> {
        self.budget = self.budget.checked_sub(1)?;
        if let Some(v) = scalar(e, self.arg) {
            return Some(Number::Scalar(v));
        }
        if named(e, self.sum) {
            return Some(Number::Sum);
        }
        if self.counter.is_some_and(|n| named(e, n)) {
            return Some(Number::Counter);
        }
        if let Some((l, r)) = binary(e, "+") {
            return Some(Number::Add(
                Box::new(self.number(l)?),
                Box::new(self.number(r)?),
            ));
        }
        if let Expr::Index {
            obj,
            index,
            optional: false,
            ..
        } = bare(e)
        {
            let k = usize::try_from(integer(index)?).ok()?;
            if named(obj, self.array) {
                return Some(Number::Read(k));
            }
            // A single removed element consumed immediately needs no result array.
            let (receiver, [ArrayElem::Item(start), ArrayElem::Item(count), ArrayElem::Item(item)]) =
                method(obj, "splice")?
            else {
                return None;
            };
            if k != 0 || !named(receiver, self.array) || integer(count)? != 1 {
                return None;
            }
            self.record("splice");
            self.calls += 1; // species getter
            return Some(Number::Replace(
                usize::try_from(integer(start)?).ok()?,
                Box::new(self.number(item)?),
            ));
        }
        for name in ["pop", "shift", "push", "unshift"] {
            if let Some((obj, args)) = method(e, name) {
                if !named(obj, self.array) {
                    return None;
                }
                self.record(name);
                return Some(match (name, args) {
                    ("pop", []) => Number::Pop,
                    ("shift", []) => Number::Shift,
                    ("push", [ArrayElem::Item(x)]) => Number::Push(Box::new(self.number(x)?)),
                    ("unshift", [ArrayElem::Item(x)]) => Number::Unshift(Box::new(self.number(x)?)),
                    _ => return None,
                });
            }
        }
        None
    }

    fn record(&mut self, name: &'static str) {
        self.calls += 1;
        if !self.methods.contains(&name) {
            self.methods.push(name);
        }
    }
}

pub(super) fn build<'a>(
    body: &'a [Stmt],
    result: &'a Expr,
    arg: &'a str,
    array: &'a str,
    source: &'a str,
    mut names: Names<'a>,
) -> Option<Plan> {
    let [_, acc @ Stmt::VarDecl {
        kind: DeclKind::Let,
        ..
    }, Stmt::For {
        init: Some(init),
        test: Some(test),
        update: Some(update),
        body,
    }] = body
    else {
        return None;
    };
    let (sum, initial) = decl(acc)?;
    let (counter, start) = loop_counter(init, update, "++")?;
    for name in [source, array, sum, counter] {
        names.add(name)?;
    }
    let (lhs, limit) = binary(test, "<")?;
    let start = integer(start)?;
    let end = integer(limit)?;
    let trips = end.checked_sub(start)?;
    if !named(lhs, counter) || !(1..=1024).contains(&trips) {
        return None;
    }
    let mut c = Compiler {
        array,
        arg,
        sum,
        counter: Some(counter),
        methods: vec!["slice"],
        calls: 0,
        budget: 32,
    };
    let mut steps = Vec::new();
    for stmt in block(body) {
        let Stmt::Expr(e) = stmt else { return None };
        if let Expr::Assign { op, target, value } = bare(e) {
            if **op != "+=" || !named(target, sum) {
                return None;
            }
            steps.push((true, c.number(value)?));
        } else {
            steps.push((false, c.number(e)?));
        }
    }
    if c.calls == 0 {
        return None;
    }
    // Charge the function, slice and its species getter once per call.
    let calls = 3 + c.calls * trips as u32;
    c.counter = None;
    c.calls = 0;
    let result = c.number(result)?;
    Some(Plan {
        source: source.into(),
        methods: c.methods,
        iterates: false,
        operation: Operation::Mutation(Loop {
            init: scalar(initial, arg)?,
            start,
            end,
            body: steps,
            result,
            calls: calls + c.calls,
        }),
    })
}

struct State {
    data: VecDeque<f64>,
    arg: i32,
    counter: i32,
    sum: f64,
}

impl State {
    fn eval(&mut self, e: &Number) -> Option<f64> {
        Some(match e {
            Number::Scalar(v) => v.get(self.arg) as f64,
            Number::Counter => self.counter as f64,
            Number::Sum => self.sum,
            Number::Add(l, r) => self.eval(l)? + self.eval(r)?,
            Number::Read(k) => *self.data.get(*k)?,
            Number::Pop => self.data.pop_back()?,
            Number::Shift => self.data.pop_front()?,
            Number::Push(x) | Number::Unshift(x) => {
                let value = self.eval(x)?;
                if self.data.len() >= crate::interpreter::MAX_ARRAY_OP_LEN {
                    return None;
                }
                if matches!(e, Number::Push(_)) {
                    self.data.push_back(value)
                } else {
                    self.data.push_front(value)
                }
                self.data.len() as f64
            }
            Number::Replace(k, x) => {
                // Arguments can mutate the deque before splice reads its length.
                let value = self.eval(x)?;
                std::mem::replace(self.data.get_mut(*k)?, value)
            }
        })
    }
}

impl Loop {
    pub(in crate::bytecode::array_fold) fn run(
        &self,
        data: &[f64],
        arg: i32,
    ) -> Option<(f64, u32)> {
        // Leave room for an initial insertion without reallocating the copy.
        let mut copy = Vec::with_capacity(data.len() + 1);
        copy.extend_from_slice(data);
        let mut state = State {
            data: VecDeque::from(copy),
            arg,
            counter: self.start,
            sum: self.init.get(arg) as f64,
        };
        for k in self.start..self.end {
            state.counter = k;
            for (accumulate, expr) in &self.body {
                let value = state.eval(expr)?;
                if *accumulate {
                    state.sum += value;
                }
            }
        }
        Some((state.eval(&self.result)?, self.calls))
    }
}
