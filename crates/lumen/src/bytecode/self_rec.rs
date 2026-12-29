//! Fast unboxed integer execution for linear two-call self-recursive numeric
//! functions of the form:
//! `function f(n) { return n < limit ? (n | const) : f(n - d1) op f(n - d2); }`
//! Falls back to the regular VM/JIT on any non-exact argument, `-0`, overflow,
//! depth limit, cancellation/interrupt, or rebound self-reference.
use super::Chunk;
use crate::ast::{ArrayElem, Expr, Function, Pattern, Stmt};
use crate::interpreter::{Env, Interp, MAX_EVAL_DEPTH};
use crate::value::{Gc, Value};
use std::rc::Rc;

const EXACT: i64 = (1 << 53) - 1;
const MAX_CALL_BUDGET: u64 = 200_000_000;

#[derive(Clone, Copy)]
enum BinOp {
    Add,
    Sub,
    Mul,
}

pub(crate) struct Plan {
    name: Box<str>,
    lt_inclusive: bool,
    limit: i64,
    base_is_param: bool,
    base_const: i64,
    d1: i64,
    d2: i64,
    op: BinOp,
}

impl Plan {
    pub(crate) fn build(func: &Function) -> Option<Self> {
        if func.is_async || func.is_generator || func.is_method {
            return None;
        }
        let name = func.name.as_deref()?;
        if func.params.len() != 1 {
            return None;
        }
        let p = &func.params[0];
        if p.rest || p.default.is_some() {
            return None;
        }
        let Pattern::Ident(param) = &p.pattern else {
            return None;
        };
        if param.as_str() == name {
            return None;
        }
        let param = param.as_str();
        let (test, cons, alt) = match_cond_stmts(&func.body)?;
        let (lt_inclusive, limit) = match_limit(test, param)?;
        let (base_is_param, base_const) = match_base(cons, param)?;
        let (op, d1, d2) = match_linear2_rec(alt, name, param)?;
        Some(Self {
            name: name.into(),
            lt_inclusive,
            limit,
            base_is_param,
            base_const,
            d1,
            d2,
            op,
        })
    }

    pub(crate) fn run(
        &self,
        interp: &Interp,
        fn_obj: &Gc,
        closure: &Env,
        args: &[Value],
    ) -> Option<Value> {
        if args.len() != 1
            || interp.multi_realm()
            || interp.execution_control.is_some()
            || interp.is_interrupted()
            || interp.depth + 1 >= MAX_EVAL_DEPTH
            || closure.borrow().under_with
        {
            return None;
        }
        // Verify that `self.name` still resolves directly to `fn_obj` without an accessor.
        let mut self_ok = false;
        if let Some(binding) = closure.borrow().vars.get(self.name.as_ref()) {
            self_ok = matches!(&binding.value, Value::Obj(o) if Rc::ptr_eq(o, fn_obj));
        } else if Rc::ptr_eq(closure, &interp.global_env) {
            if let Some(prop) = interp.global.borrow().props.get(self.name.as_ref()) {
                self_ok = !prop.accessor()
                    && matches!(prop.value(), Value::Obj(o) if Rc::ptr_eq(&o, fn_obj));
            }
        }
        if !self_ok {
            return None;
        }

        let Value::Num(n) = args[0] else {
            return None;
        };
        let n = exact_i64(n)?;

        // Keep native stack usage tiny; deeper recursion falls back to the VM's depth check.
        let max_depth = (MAX_EVAL_DEPTH - interp.depth).saturating_sub(1).min(128) as usize;
        let mut budget = MAX_CALL_BUDGET;
        let out = eval_linear2(
            n,
            self.lt_inclusive,
            self.limit,
            self.base_is_param,
            self.base_const,
            self.d1,
            self.d2,
            self.op,
            max_depth,
            &mut budget,
        )?;
        if !(-EXACT..=EXACT).contains(&out) {
            return None;
        }
        Some(Value::Num(out as f64))
    }
}

impl Chunk {
    pub(crate) fn try_self_rec(
        &self,
        interp: &Interp,
        func: &Function,
        fn_obj: &Gc,
        closure: &Env,
        args: &[Value],
    ) -> Option<Value> {
        let plan = self
            .self_rec
            .get_or_init(|| Plan::build(func).map(Box::new))
            .as_deref()?;
        plan.run(interp, fn_obj, closure, args)
    }
}

fn unwrap_paren(mut expr: &Expr) -> &Expr {
    while let Expr::Paren(inner) = expr {
        expr = inner;
    }
    expr
}

fn exact_i64(n: f64) -> Option<i64> {
    if !n.is_finite() || n.trunc() != n || n.abs() > EXACT as f64 {
        return None;
    }
    if n == 0.0 && n.is_sign_negative() {
        return None;
    }
    Some(n as i64)
}

fn match_lit(expr: &Expr) -> Option<i64> {
    match unwrap_paren(expr) {
        Expr::Num(n) => exact_i64(*n),
        Expr::Unary { op, arg } if **op == "-" => match unwrap_paren(arg) {
            Expr::Num(n) => exact_i64(-*n),
            _ => None,
        },
        _ => None,
    }
}

fn match_return_expr(stmt: &Stmt) -> Option<&Expr> {
    match stmt {
        Stmt::Return(Some(e)) => Some(e),
        Stmt::Block(b) => match &b.statements[..] {
            [Stmt::Return(Some(e))] => Some(e),
            _ => None,
        },
        _ => None,
    }
}

fn match_cond_stmts(stmts: &[Stmt]) -> Option<(&Expr, &Expr, &Expr)> {
    match stmts {
        [Stmt::Return(Some(expr))] => match unwrap_paren(expr) {
            Expr::Cond { test, cons, alt } => Some((test, cons, alt)),
            _ => None,
        },
        [Stmt::If {
            test,
            cons,
            alt: Some(alt),
        }] => Some((test, match_return_expr(cons)?, match_return_expr(alt)?)),
        [Stmt::If {
            test,
            cons,
            alt: None,
        }, Stmt::Return(Some(alt))] => Some((test, match_return_expr(cons)?, alt)),
        _ => None,
    }
}

fn match_limit(test: &Expr, param: &str) -> Option<(bool, i64)> {
    let Expr::Binary { op, left, right } = unwrap_paren(test) else {
        return None;
    };
    let lt_inclusive = match **op {
        "<" => false,
        "<=" => true,
        _ => return None,
    };
    let Expr::Ident(name) = unwrap_paren(left) else {
        return None;
    };
    if name.as_ref() != param {
        return None;
    }
    Some((lt_inclusive, match_lit(right)?))
}

fn match_base(expr: &Expr, param: &str) -> Option<(bool, i64)> {
    let expr = unwrap_paren(expr);
    if matches!(expr, Expr::Ident(name) if name.as_ref() == param) {
        return Some((true, 0));
    }
    Some((false, match_lit(expr)?))
}

fn match_self_sub_call(expr: &Expr, self_name: &str, param: &str) -> Option<i64> {
    let Expr::Call {
        callee,
        args,
        optional: false,
    } = unwrap_paren(expr)
    else {
        return None;
    };
    if !matches!(unwrap_paren(callee), Expr::Ident(name) if name.as_ref() == self_name) {
        return None;
    }
    let [ArrayElem::Item(arg)] = &args[..] else {
        return None;
    };
    let Expr::Binary { op, left, right } = unwrap_paren(arg) else {
        return None;
    };
    if **op != "-" || !matches!(unwrap_paren(left), Expr::Ident(name) if name.as_ref() == param) {
        return None;
    }
    let d = match_lit(right)?;
    (d > 0).then_some(d)
}

fn match_linear2_rec(expr: &Expr, self_name: &str, param: &str) -> Option<(BinOp, i64, i64)> {
    let Expr::Binary { op, left, right } = unwrap_paren(expr) else {
        return None;
    };
    let op = match **op {
        "+" => BinOp::Add,
        "-" => BinOp::Sub,
        "*" => BinOp::Mul,
        _ => return None,
    };
    let d1 = match_self_sub_call(left, self_name, param)?;
    let d2 = match_self_sub_call(right, self_name, param)?;
    Some((op, d1, d2))
}

#[inline]
#[allow(clippy::too_many_arguments)]
fn eval_linear2(
    n: i64,
    lt_inclusive: bool,
    limit: i64,
    base_is_param: bool,
    base_const: i64,
    d1: i64,
    d2: i64,
    op: BinOp,
    depth: usize,
    budget: &mut u64,
) -> Option<i64> {
    if *budget == 0 || depth == 0 || !(-EXACT..=EXACT).contains(&n) {
        return None;
    }
    *budget -= 1;
    let base = if lt_inclusive { n <= limit } else { n < limit };
    if base {
        return Some(if base_is_param { n } else { base_const });
    }
    let a = eval_linear2(
        n.checked_sub(d1)?,
        lt_inclusive,
        limit,
        base_is_param,
        base_const,
        d1,
        d2,
        op,
        depth - 1,
        budget,
    )?;
    let b = eval_linear2(
        n.checked_sub(d2)?,
        lt_inclusive,
        limit,
        base_is_param,
        base_const,
        d1,
        d2,
        op,
        depth - 1,
        budget,
    )?;
    let r = match op {
        BinOp::Add => a.checked_add(b)?,
        BinOp::Sub => a.checked_sub(b)?,
        BinOp::Mul => {
            if (a == 0 && b < 0) || (b == 0 && a < 0) {
                return None;
            }
            a.checked_mul(b)?
        }
    };
    (-EXACT..=EXACT).contains(&r).then_some(r)
}
