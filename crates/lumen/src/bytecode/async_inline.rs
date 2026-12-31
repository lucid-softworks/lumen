//! Inline directly awaited numeric functions during a full microtask drain.
//! When no other job is runnable, each fulfilled await would enqueue only
//! the next step of this same computation. Prove that no step can run user
//! code, observe the intermediate promises or enqueue work before removing
//! the suspension points. The ordinary async chunk remains intact for all
//! other calls, including initial entry and single-job stepping.
use super::{Abrupt, Chunk, Interp, Value};
use crate::ast::*;
use crate::value::{Callable, Gc};
use std::rc::Rc;

pub(super) fn run(i: &mut Interp, callee: &Value, args: &[Value]) -> Option<Result<Value, Abrupt>> {
    let callee = callee.as_obj()?;
    let user = match &callee.borrow().call {
        Callable::User(user) if user.func.is_async => user.clone(),
        _ => return None,
    };
    let f = &user.func;
    // Hooks observe the promises and jobs that inlining removes.
    if i.multi_realm() || i.promise_hooks.is_some() {
        return None;
    }
    let inline = f.body.guarded.get_or_init(|| lower(f)).as_ref()?;
    if args.len() != f.params.len() || !args.iter().all(|a| matches!(a, Value::Num(_))) {
        return None;
    }
    // Resolve without executing getters, including a possible lexical shadow.
    let mut scope = Some(user.env.clone());
    while let Some(env) = scope {
        let e = env.borrow();
        if e.with_obj.is_some() || e.vars.contains_key("Promise") {
            return None;
        }
        scope = e.parent.clone();
    }
    let ctor = i.promise_intrinsics[0].upgrade()?;
    let resolve = i.promise_intrinsics[1].upgrade()?;
    let proto = i.extra_protos.get("Promise")?;
    if !owns(&i.global, "Promise", &ctor)
        || !owns(&ctor, "resolve", &resolve)
        || !owns(&ctor, "prototype", proto)
        || !owns(proto, "constructor", &ctor)
    {
        return None;
    }
    Some(i.run_compiled_chunk(f, inline, &user.env, Value::Undefined, args, false))
}

fn owns(obj: &Gc, name: &str, expected: &Gc) -> bool {
    obj.borrow().props.get(name).is_some_and(|p| {
        !p.accessor() && p.value().as_obj().is_some_and(|v| Rc::ptr_eq(v, expected))
    })
}

fn lower(func: &Function) -> Option<Rc<Chunk>> {
    if func.is_generator || func.name.as_deref() == Some("Promise") {
        return None;
    }
    let mut names = Vec::new();
    for p in &func.params {
        if p.rest || p.default.is_some() {
            return None;
        }
        declare(&p.pattern, &mut names)?;
    }
    let mut f = func.clone();
    let (last, body) = f.body.split_last_mut()?;
    for s in body {
        statement(s, &mut names)?;
    }
    let Stmt::Return(Some(e)) = last else {
        return None;
    };
    numeric(e, &names)?;
    f.is_async = false;
    f.scan.set(0);
    super::compile(&f)
}

fn declare(pattern: &Pattern, names: &mut Vec<String>) -> Option<()> {
    let Pattern::Ident(n) = pattern else {
        return None;
    };
    if n == "Promise" || n == "arguments" || names.contains(n) {
        return None;
    }
    names.push(n.clone());
    Some(())
}

fn statement(s: &mut Stmt, names: &mut Vec<String>) -> Option<()> {
    match s {
        Stmt::VarDecl {
            kind: DeclKind::Let,
            decls,
        } => {
            for (p, e) in decls {
                numeric(e.as_mut()?, names)?;
                declare(p, names)?;
            }
        }
        Stmt::Expr(e) => numeric(e, names)?,
        Stmt::For {
            init: Some(init),
            test: Some(test),
            update: Some(update),
            body,
        } => {
            let ForInit::VarDecl {
                kind: DeclKind::Let,
                decls,
            } = &mut **init
            else {
                return None;
            };
            let [(p, Some(e))] = &mut decls[..] else {
                return None;
            };
            numeric(e, names)?;
            declare(p, names)?;
            let Expr::Binary { op, left, right } = &mut **test else {
                return None;
            };
            if !matches!(**op, "<" | "<=" | ">" | ">=") {
                return None;
            }
            numeric(left, names)?;
            numeric(right, names)?;
            numeric(update, names)?;
            statement(body, names)?;
            names.pop();
        }
        Stmt::Block(stmts) => {
            let len = names.len();
            for s in stmts {
                statement(s, names)?
            }
            names.truncate(len);
        }
        _ => return None,
    }
    Some(())
}

fn numeric(e: &mut Expr, names: &[String]) -> Option<()> {
    let local = |e: &Expr| matches!(e,Expr::Ident(n) if names.iter().any(|s|s==n.as_str()));
    match e {
        Expr::Num(_) => (),
        Expr::Ident(_) if local(e) => (),
        Expr::Update { arg, .. } if local(arg) => (),
        Expr::Assign { op, target, value }
            if local(target) && matches!(**op, "=" | "+=" | "-=" | "*=" | "/=" | "%=") =>
        {
            numeric(value, names)?
        }
        Expr::Binary { op, left, right } if matches!(**op, "+" | "-" | "*" | "/" | "%") => {
            numeric(left, names)?;
            numeric(right, names)?;
        }
        Expr::Await(arg) => {
            let inner = if let Expr::Call {
                callee,
                args,
                optional: false,
            } = &mut **arg
            {
                let Expr::Member {
                    obj,
                    prop,
                    optional: false,
                    ..
                } = &**callee
                else {
                    return None;
                };
                if !matches!(&**obj,Expr::Ident(n) if n=="Promise") || &**prop != "resolve" {
                    return None;
                }
                let [ArrayElem::Item(value)] = &mut **args else {
                    return None;
                };
                value
            } else {
                &mut **arg
            };
            numeric(inner, names)?;
            *e = std::mem::replace(inner, Expr::Undefined);
        }
        _ => return None,
    }
    Some(())
}
