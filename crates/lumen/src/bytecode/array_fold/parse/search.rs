//! Fuse searches for the same induction variable into one first-match scan.
//! Capturing a for-let binding normally requires a fresh scope per iteration.
//! Only bypass that allocation when no callback can escape or run user code.
use super::*;
use crate::{
    interpreter::{Env, Interp},
    value::Value,
};
use std::rc::Rc;

pub(crate) fn search_sum(i: &mut Interp, f: &Function, env: &Env, args: &[Value]) -> Option<Value> {
    let [Value::Num(start)] = args else {
        return None;
    };
    let [Stmt::VarDecl {
        kind: DeclKind::Let,
        decls,
    }, Stmt::For {
        init: Some(init),
        test: Some(test),
        update: Some(update),
        body,
    }, Stmt::Return(Some(result))] = f.body.as_slice()
    else {
        return None;
    };
    let [(Pattern::Ident(acc), Some(initial))] = decls.as_slice() else {
        return None;
    };
    let mut sum = integer(initial)? as f64;
    let ForInit::VarDecl {
        kind: DeclKind::Let,
        decls,
    } = &**init
    else {
        return None;
    };
    let [(Pattern::Ident(key), Some(first))] = decls.as_slice() else {
        return None;
    };
    let (left, limit) = binary(test, "<")?;
    let limit = integer(limit)? as f64;
    let step = match bare(update) {
        Expr::Assign { op, target, value } if **op == "+=" && named(target, key) => integer(value)?,
        Expr::Update { op, arg, .. } if **op == "++" && named(arg, key) => 1,
        _ => return None,
    };
    let arg = param(f, 0)?;
    if f.params.len() != 1
        || !named(first, arg)
        || !named(left, key)
        || !named(result, acc)
        || step <= 0
        || *start != *start as i32 as f64
        || i.multi_realm()
        || i.depth + 4 >= crate::interpreter::MAX_EVAL_DEPTH
        || crate::bytecode::jit_opstat_enabled()
        || crate::bytecode::jit_callstat_enabled()
    {
        return None;
    }
    let mut names = Names(vec![arg]);
    if let Some(name) = f.name.as_deref() {
        names.add(name)?;
    }
    names.add(acc)?;
    names.add(key)?;
    let mut methods = Vec::new();
    let mut source = None;
    let mut callbacks = 0;
    for stmt in block(body) {
        let Stmt::Expr(Expr::Assign { op, target, value }) = stmt else {
            return None;
        };
        if **op != "+=" || !named(target, acc) {
            return None;
        }
        let (name, (recv, predicate)) =
            ["find", "findIndex", "some", "every", "includes", "indexOf"]
                .into_iter()
                .find_map(|name| unary(value, name).map(|call| (name, call)))?;
        let recv = ident(recv)?;
        if let Some(src) = source {
            if recv != src {
                return None;
            }
        } else {
            names.add(recv)?;
            source = Some(recv);
        }
        if matches!(name, "includes" | "indexOf") {
            if !named(predicate, key) {
                return None;
            }
        } else {
            let cb = arrow(predicate, 1)?;
            let x = param(cb, 0)?;
            let (a, b) = binary(returned(cb)?, if name == "every" { "!==" } else { "===" })?;
            if x == key || !((named(a, x) && named(b, key)) || (named(b, x) && named(a, key))) {
                return None;
            }
            callbacks += 1;
        }
        methods.push(name);
    }
    if callbacks == 0 {
        return None;
    }
    let scope = env.try_borrow().ok()?;
    let binding = scope.vars.get(source?)?;
    if scope.under_with || !binding.initialized || binding.import_ref.is_some() {
        return None;
    }
    let src = binding.value.as_obj()?;
    if !i.ordinary_get_ptr(Rc::as_ptr(src) as usize)
        || !i.ordinary_get_ptr(Rc::as_ptr(&i.array_proto) as usize)
    {
        return None;
    }
    let b = src.try_borrow().ok()?;
    let data = crate::bytecode::array_destructure::dense_integers(&b, &i.array_proto)?;
    super::super::check_methods(i, &b, &methods)?;
    // Bound work between interrupt checks, including empty-array misses.
    let trips = ((limit - start) / step as f64).ceil().max(0.) as usize;
    if trips > 65536 / data.len().max(1) / methods.len() {
        return None;
    }
    let mut calls = 0;
    let mut needle = *start;
    while needle < limit {
        let hit = data.iter().position(|&x| x == needle);
        calls += methods.len() + callbacks * hit.map_or(data.len(), |k| k + 1);
        for &method in &methods {
            sum += match method {
                "find" => hit.map_or(f64::NAN, |k| data[k]),
                "indexOf" | "findIndex" => hit.map_or(-1., |k| k as f64),
                "every" => hit.is_none() as u8 as f64,
                _ => hit.is_some() as u8 as f64,
            };
        }
        needle += step as f64;
    }
    if !i.try_batch_calls(calls as u32) {
        return None;
    }
    #[cfg(test)]
    super::super::tests::HITS.set(super::super::tests::HITS.get() + 1);
    Some(Value::Num(sum))
}
