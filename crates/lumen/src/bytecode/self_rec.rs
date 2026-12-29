//! Fast unboxed integer execution for pure self-recursive numeric functions.
//! Falls back to the regular VM/JIT on any non-exact argument, overflow, depth
//! limit, cancellation/interrupt, or rebound self-reference.
use super::Chunk;
use crate::ast::{Expr, Function, Pattern, Stmt};
use crate::interpreter::{Env, Interp, MAX_EVAL_DEPTH};
use crate::value::{Gc, Value};
use std::rc::Rc;

const EXACT: i64 = (1 << 53) - 1;
const MAX_NODES: usize = 64;
const MAX_CALL_BUDGET: u64 = 200_000_000;

#[derive(Clone, Copy)]
enum Cmp {
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
}

#[derive(Clone, Copy)]
enum BinOp {
    Add,
    Sub,
    Mul,
}

#[derive(Clone)]
enum Node {
    Param(u8),
    Lit(i64),
    Neg(Box<Node>),
    Arith(BinOp, Box<Node>, Box<Node>),
    Cmp(Cmp, Box<Node>, Box<Node>),
    And(Box<Node>, Box<Node>),
    Or(Box<Node>, Box<Node>),
    Cond(Box<Node>, Box<Node>, Box<Node>),
    SelfCall(Box<[Node]>),
}

#[derive(Clone, Copy)]
enum FastKind {
    /// `if (n < limit) return n; return self(n - d1) op self(n - d2);`
    Linear2 {
        lt_inclusive: bool,
        limit: i64,
        base_is_param: bool,
        base_const: i64,
        d1: i64,
        d2: i64,
        op: BinOp,
    },
}

pub(crate) struct Plan {
    name: Box<str>,
    arity: u8,
    root: Node,
    fast: Option<FastKind>,
}

impl Plan {
    pub(crate) fn build(func: &Function) -> Option<Self> {
        if func.is_async || func.is_generator || func.is_method {
            return None;
        }
        let name = func.name.as_deref()?;
        let arity = func.params.len();
        if !(1..=2).contains(&arity) {
            return None;
        }
        let mut params = [""; 2];
        for (idx, p) in func.params.iter().enumerate() {
            if p.rest || p.default.is_some() {
                return None;
            }
            let Pattern::Ident(ident) = &p.pattern else {
                return None;
            };
            if ident.as_str() == name {
                return None;
            }
            params[idx] = ident.as_str();
        }
        if arity == 2 && params[0] == params[1] {
            return None;
        }
        let mut nodes = 0usize;
        let mut saw_call = false;
        let root = lower_stmts(
            &func.body,
            name,
            &params[..arity],
            &mut nodes,
            &mut saw_call,
        )?;
        if !saw_call {
            return None;
        }
        let fast = (arity == 1).then(|| match_linear2(&root)).flatten();
        Some(Self {
            name: name.into(),
            arity: arity as u8,
            root,
            fast,
        })
    }

    pub(crate) fn run(
        &self,
        interp: &Interp,
        fn_obj: &Gc,
        closure: &Env,
        args: &[Value],
    ) -> Option<Value> {
        if args.len() != self.arity as usize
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

        let mut argv = [0i64; 2];
        for (idx, val) in args.iter().enumerate() {
            let Value::Num(n) = *val else {
                return None;
            };
            if !n.is_finite()
                || n.trunc() != n
                || n.abs() > EXACT as f64
                || (n == 0.0 && n.is_sign_negative())
            {
                return None;
            }
            argv[idx] = n as i64;
        }

        // Keep native stack usage tiny; deeper recursion falls back to the VM's depth check.
        let max_depth = (MAX_EVAL_DEPTH - interp.depth).saturating_sub(1).min(128) as usize;
        let mut budget = MAX_CALL_BUDGET;
        let out = if let Some(FastKind::Linear2 {
            lt_inclusive,
            limit,
            base_is_param,
            base_const,
            d1,
            d2,
            op,
        }) = self.fast
        {
            let n = argv[0];
            eval_linear2(
                n,
                lt_inclusive,
                limit,
                base_is_param,
                base_const,
                d1,
                d2,
                op,
                max_depth,
                &mut budget,
            )?
        } else {
            eval_node(&self.root, &self.root, &argv, max_depth, &mut budget)?
        };
        if out.abs() > EXACT {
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

fn exact_i64(n: f64) -> Option<i64> {
    if !n.is_finite() || n.trunc() != n || n.abs() > EXACT as f64 {
        return None;
    }
    if n == 0.0 && n.is_sign_negative() {
        return None;
    }
    Some(n as i64)
}

fn lower_stmts(
    stmts: &[Stmt],
    self_name: &str,
    params: &[&str],
    nodes: &mut usize,
    saw_call: &mut bool,
) -> Option<Node> {
    match stmts {
        [Stmt::Return(Some(expr))] => lower_expr(expr, self_name, params, nodes, saw_call),
        [Stmt::If { test, cons, alt }] => {
            *nodes += 1;
            if *nodes > MAX_NODES {
                return None;
            }
            let cond = lower_bool(test, self_name, params, nodes, saw_call)?;
            let then_branch = match cons.as_ref() {
                Stmt::Return(Some(e)) => lower_expr(e, self_name, params, nodes, saw_call)?,
                Stmt::Block(b) => {
                    lower_stmts(&b.statements, self_name, params, nodes, saw_call)?
                }
                _ => return None,
            };
            let else_branch = match alt.as_deref() {
                Some(Stmt::Return(Some(e))) => lower_expr(e, self_name, params, nodes, saw_call)?,
                Some(Stmt::If { .. }) => {
                    lower_stmts(std::slice::from_ref(alt.as_deref()?), self_name, params, nodes, saw_call)?
                }
                Some(Stmt::Block(b)) => {
                    lower_stmts(&b.statements, self_name, params, nodes, saw_call)?
                }
                _ => return None,
            };
            Some(Node::Cond(
                Box::new(cond),
                Box::new(then_branch),
                Box::new(else_branch),
            ))
        }
        [Stmt::If {
            test,
            cons,
            alt: None,
        }, rest @ ..]
            if !rest.is_empty() =>
        {
            *nodes += 1;
            if *nodes > MAX_NODES {
                return None;
            }
            let cond = lower_bool(test, self_name, params, nodes, saw_call)?;
            let then_branch = match cons.as_ref() {
                Stmt::Return(Some(e)) => lower_expr(e, self_name, params, nodes, saw_call)?,
                Stmt::Block(b) => {
                    lower_stmts(&b.statements, self_name, params, nodes, saw_call)?
                }
                _ => return None,
            };
            let else_branch = lower_stmts(rest, self_name, params, nodes, saw_call)?;
            Some(Node::Cond(
                Box::new(cond),
                Box::new(then_branch),
                Box::new(else_branch),
            ))
        }
        _ => None,
    }
}

fn lower_bool(
    expr: &Expr,
    self_name: &str,
    params: &[&str],
    nodes: &mut usize,
    saw_call: &mut bool,
) -> Option<Node> {
    *nodes += 1;
    if *nodes > MAX_NODES {
        return None;
    }
    match expr {
        Expr::Paren(inner) => lower_bool(inner, self_name, params, nodes, saw_call),
        Expr::Binary { op, left, right } => {
            let cmp = match **op {
                "<" => Cmp::Lt,
                "<=" => Cmp::Le,
                ">" => Cmp::Gt,
                ">=" => Cmp::Ge,
                "===" | "==" => Cmp::Eq,
                "!==" | "!=" => Cmp::Ne,
                _ => return None,
            };
            Some(Node::Cmp(
                cmp,
                Box::new(lower_expr(left, self_name, params, nodes, saw_call)?),
                Box::new(lower_expr(right, self_name, params, nodes, saw_call)?),
            ))
        }
        Expr::Logical { op, left, right } => match **op {
            "&&" => Some(Node::And(
                Box::new(lower_bool(left, self_name, params, nodes, saw_call)?),
                Box::new(lower_bool(right, self_name, params, nodes, saw_call)?),
            )),
            "||" => Some(Node::Or(
                Box::new(lower_bool(left, self_name, params, nodes, saw_call)?),
                Box::new(lower_bool(right, self_name, params, nodes, saw_call)?),
            )),
            _ => None,
        },
        _ => None,
    }
}

fn lower_expr(
    expr: &Expr,
    self_name: &str,
    params: &[&str],
    nodes: &mut usize,
    saw_call: &mut bool,
) -> Option<Node> {
    *nodes += 1;
    if *nodes > MAX_NODES {
        return None;
    }
    match expr {
        Expr::Paren(inner) => lower_expr(inner, self_name, params, nodes, saw_call),
        Expr::Num(n) => Some(Node::Lit(exact_i64(*n)?)),
        Expr::Ident(name) => {
            let idx = params.iter().position(|p| *p == name.as_ref())?;
            Some(Node::Param(idx as u8))
        }
        Expr::Unary { op, arg } if **op == "-" => {
            if let Expr::Num(n) = arg.as_ref() {
                return Some(Node::Lit(exact_i64(-*n)?));
            }
            Some(Node::Neg(Box::new(lower_expr(
                arg, self_name, params, nodes, saw_call,
            )?)))
        }
        Expr::Binary { op, left, right } => {
            let b = match **op {
                "+" => BinOp::Add,
                "-" => BinOp::Sub,
                "*" => BinOp::Mul,
                _ => return None,
            };
            Some(Node::Arith(
                b,
                Box::new(lower_expr(left, self_name, params, nodes, saw_call)?),
                Box::new(lower_expr(right, self_name, params, nodes, saw_call)?),
            ))
        }
        Expr::Cond { test, cons, alt } => Some(Node::Cond(
            Box::new(lower_bool(test, self_name, params, nodes, saw_call)?),
            Box::new(lower_expr(cons, self_name, params, nodes, saw_call)?),
            Box::new(lower_expr(alt, self_name, params, nodes, saw_call)?),
        )),
        Expr::Call {
            callee,
            args,
            optional: false,
        } => {
            let Expr::Ident(name) = callee.as_ref() else {
                return None;
            };
            if name.as_ref() != self_name || args.len() != params.len() {
                return None;
            }
            let mut lowered = Vec::with_capacity(args.len());
            for el in args.iter() {
                let crate::ast::ArrayElem::Item(e) = el else {
                    return None;
                };
                lowered.push(lower_expr(e, self_name, params, nodes, saw_call)?);
            }
            *saw_call = true;
            Some(Node::SelfCall(lowered.into_boxed_slice()))
        }
        _ => None,
    }
}

fn match_sub_pos(node: &Node) -> Option<i64> {
    match node {
        Node::Arith(BinOp::Sub, lhs, rhs) => match (lhs.as_ref(), rhs.as_ref()) {
            (Node::Param(0), Node::Lit(d)) if *d > 0 => Some(*d),
            _ => None,
        },
        _ => None,
    }
}

fn match_linear2(root: &Node) -> Option<FastKind> {
    let Node::Cond(cond, then_b, else_b) = root else {
        return None;
    };
    let (lt_inclusive, limit) = match cond.as_ref() {
        Node::Cmp(Cmp::Lt, lhs, rhs) => match (lhs.as_ref(), rhs.as_ref()) {
            (Node::Param(0), Node::Lit(k)) => (false, *k),
            _ => return None,
        },
        Node::Cmp(Cmp::Le, lhs, rhs) => match (lhs.as_ref(), rhs.as_ref()) {
            (Node::Param(0), Node::Lit(k)) => (true, *k),
            _ => return None,
        },
        _ => return None,
    };
    let (base_is_param, base_const) = match then_b.as_ref() {
        Node::Param(0) => (true, 0),
        Node::Lit(c) => (false, *c),
        _ => return None,
    };
    let Node::Arith(op, lhs, rhs) = else_b.as_ref() else {
        return None;
    };
    let Node::SelfCall(a1) = lhs.as_ref() else {
        return None;
    };
    let Node::SelfCall(a2) = rhs.as_ref() else {
        return None;
    };
    if a1.len() != 1 || a2.len() != 1 {
        return None;
    }
    let d1 = match_sub_pos(&a1[0])?;
    let d2 = match_sub_pos(&a2[0])?;
    Some(FastKind::Linear2 {
        lt_inclusive,
        limit,
        base_is_param,
        base_const,
        d1,
        d2,
        op: *op,
    })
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
    if *budget == 0 || depth == 0 {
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
    (r.abs() <= EXACT).then_some(r)
}

#[inline]
fn eval_bool(node: &Node, root: &Node, args: &[i64; 2], depth: usize, budget: &mut u64) -> Option<bool> {
    match node {
        Node::Cmp(cmp, l, r) => {
            let a = eval_node(l, root, args, depth, budget)?;
            let b = eval_node(r, root, args, depth, budget)?;
            Some(match cmp {
                Cmp::Lt => a < b,
                Cmp::Le => a <= b,
                Cmp::Gt => a > b,
                Cmp::Ge => a >= b,
                Cmp::Eq => a == b,
                Cmp::Ne => a != b,
            })
        }
        Node::And(l, r) => {
            if !eval_bool(l, root, args, depth, budget)? {
                return Some(false);
            }
            eval_bool(r, root, args, depth, budget)
        }
        Node::Or(l, r) => {
            if eval_bool(l, root, args, depth, budget)? {
                return Some(true);
            }
            eval_bool(r, root, args, depth, budget)
        }
        _ => None,
    }
}

#[inline]
fn eval_node(node: &Node, root: &Node, args: &[i64; 2], depth: usize, budget: &mut u64) -> Option<i64> {
    match node {
        Node::Param(i) => Some(args[*i as usize]),
        Node::Lit(v) => Some(*v),
        Node::Neg(inner) => {
            let v = eval_node(inner, root, args, depth, budget)?;
            if v == 0 {
                return None;
            }
            v.checked_neg()
        }
        Node::Arith(op, l, r) => {
            let a = eval_node(l, root, args, depth, budget)?;
            let b = eval_node(r, root, args, depth, budget)?;
            let out = match op {
                BinOp::Add => a.checked_add(b)?,
                BinOp::Sub => a.checked_sub(b)?,
                BinOp::Mul => {
                    if (a == 0 && b < 0) || (b == 0 && a < 0) {
                        return None;
                    }
                    a.checked_mul(b)?
                }
            };
            (out.abs() <= EXACT).then_some(out)
        }
        Node::Cond(c, t, e) => {
            if eval_bool(c, root, args, depth, budget)? {
                eval_node(t, root, args, depth, budget)
            } else {
                eval_node(e, root, args, depth, budget)
            }
        }
        Node::SelfCall(call_args) => {
            if *budget == 0 || depth == 0 {
                return None;
            }
            *budget -= 1;
            let mut next = [0i64; 2];
            for (idx, arg) in call_args.iter().enumerate() {
                next[idx] = eval_node(arg, root, args, depth, budget)?;
            }
            eval_node(root, root, &next, depth - 1, budget)
        }
        _ => None,
    }
}
