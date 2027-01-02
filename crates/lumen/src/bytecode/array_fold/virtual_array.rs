//! Scalar replacement for private dense copies. Lower each consumer once
//! for an untouched numeric element and once for each distinct overwrite.
//! The resulting expressions have no property reads, type tests or JS calls.
use super::parse::{bare, ident, indexed};
use crate::ast::{Expr, PropDef, PropKey};

#[derive(Clone, Copy)]
pub(super) enum Op {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}
impl Op {
    pub(super) fn parse(op: &str) -> Option<Self> {
        Some(match op {
            "+" => Self::Add,
            "-" => Self::Sub,
            "*" => Self::Mul,
            "/" => Self::Div,
            "%" => Self::Rem,
            _ => return None,
        })
    }
}

#[derive(Clone)]
pub(super) enum Number {
    Arg,
    Item,
    Acc,
    Constant(f64),
    Binary(Op, Box<Number>, Box<Number>),
}

impl Number {
    fn eval(&self, arg: f64, item: f64, acc: f64) -> f64 {
        match self {
            Self::Arg => arg,
            Self::Item => item,
            Self::Acc => acc,
            Self::Constant(x) => *x,
            Self::Binary(op, left, right) => {
                let l = left.eval(arg, item, acc);
                let r = right.eval(arg, item, acc);
                match op {
                    Op::Add => l + r,
                    Op::Sub => l - r,
                    Op::Mul => l * r,
                    Op::Div => l / r,
                    Op::Rem => l % r,
                }
            }
        }
    }

    fn span(&self, data: &[f64], arg: f64, acc: f64) -> f64 {
        // Dispatch common homogeneous spans outside the loop. Preserve
        // left-to-right rounding even for fractional or very large inputs.
        if let Self::Binary(op, l, r) = self {
            if matches!((&**l, &**r), (Self::Acc, Self::Item)) {
                match op {
                    Op::Add => return data.iter().fold(acc, |a, x| a + x),
                    Op::Mul => return data.iter().fold(acc, |a, x| a * x),
                    Op::Sub => return data.iter().fold(acc, |a, x| a - x),
                    _ => {}
                }
            }
        }
        data.iter().fold(acc, |a, &x| self.eval(arg, x, a))
    }
}

pub(super) struct Reduction {
    pub init: Number,
    pub step: Number,
    pub replacements: Vec<(usize, Number)>,
}

impl Reduction {
    pub(super) fn run(&self, data: &[f64], arg: f64) -> Option<f64> {
        let mut start = 0;
        let mut acc = self.init.eval(arg, 0., 0.);
        for (index, step) in &self.replacements {
            // Extension can expose inherited setters and holes.
            let item = *data.get(*index)?;
            acc = self.step.span(&data[start..*index], arg, acc);
            acc = step.eval(arg, item, acc);
            start = index + 1;
        }
        Some(self.step.span(&data[start..], arg, acc))
    }
}

#[derive(Clone)]
pub(super) enum Scalar {
    Numeric(Number),
    Record(Vec<(String, Number)>),
    Text(String),
    Bool(bool),
}

impl Scalar {
    pub(super) fn number(self) -> Option<Number> {
        if let Self::Numeric(n) = self {
            Some(n)
        } else {
            None
        }
    }
}

pub(super) enum Item<'a> {
    Binding(&'a str),
    Indexed(&'a str, &'a str),
}

pub(super) struct Context<'a> {
    pub arg: &'a str,
    pub bindings: Option<(&'a str, &'a Item<'a>, &'a Scalar)>,
}

impl Context<'_> {
    // Only values proven independent of JS hooks may enter the plan.
    // Bound recursion both during compilation and in the generated fold.
    pub(super) fn lower(&self, expr: &Expr) -> Option<Scalar> {
        self.lower_inner(expr, &std::cell::Cell::new(32))
    }

    fn lower_inner(&self, expr: &Expr, budget: &std::cell::Cell<u8>) -> Option<Scalar> {
        use Scalar::*;
        budget.set(budget.get().checked_sub(1)?);
        let lower = |e| self.lower_inner(e, budget);
        let expr = bare(expr);
        if let Some((acc, item, value)) = self.bindings {
            if ident(expr) == Some(acc) {
                return Some(Numeric(Number::Acc));
            }
            if match item {
                Item::Binding(n) => ident(expr) == Some(*n),
                Item::Indexed(dst, index) => indexed(expr, dst, index),
            } {
                return Some(value.clone());
            }
        }
        match expr {
            Expr::Num(x) => Some(Numeric(Number::Constant(*x))),
            Expr::Str(s) if s.as_str().len() <= 64 => Some(Text(s.to_string())),
            _ if ident(expr) == Some(self.arg) => Some(Numeric(Number::Arg)),
            Expr::Object(props) => {
                let mut fields = Vec::new();
                for prop in props {
                    let PropDef::KeyValue {
                        key: PropKey::Ident(name),
                        value,
                    } = prop
                    else {
                        return None;
                    };
                    if name.len() > 64 || name == "__proto__" {
                        return None;
                    }
                    fields.push((name.clone(), lower(value)?.number()?));
                }
                Some(Record(fields))
            }
            Expr::Member {
                obj,
                prop,
                optional: false,
                ..
            } => {
                let Record(fields) = lower(obj)? else {
                    return None;
                };
                let (_, n) = fields.into_iter().rev().find(|(name, _)| name == &**prop)?;
                Some(Numeric(n))
            }
            Expr::Unary { op, arg } if **op == "typeof" => Some(Text(
                match lower(arg)? {
                    Numeric(_) => "number",
                    Record(_) => "object",
                    Text(_) => "string",
                    Bool(_) => "boolean",
                }
                .into(),
            )),
            Expr::Binary { op, left, right } => {
                let (l, r) = (lower(left)?, lower(right)?);
                if matches!(**op, "===" | "!==") {
                    let (Text(a), Text(b)) = (l, r) else {
                        return None;
                    };
                    return Some(Bool((a == b) == (**op == "===")));
                }
                Some(Numeric(Number::Binary(
                    Op::parse(op)?,
                    Box::new(l.number()?),
                    Box::new(r.number()?),
                )))
            }
            Expr::Cond { test, cons, alt } => {
                let Bool(b) = lower(test)? else { return None };
                lower(if b { cons } else { alt })
            }
            _ => None,
        }
    }
}
