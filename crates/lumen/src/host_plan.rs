//! Read-only inspection for host optimizers. Never evaluate a JS expression, invoke a
//! property hook, or expose a reference to the interpreter in the resulting plan.

use crate::ast::{ArrayElem, DeclKind, Expr, Pattern, PropDef, PropKey, Stmt};
use crate::interpreter::Interp;
use crate::value::{Callable, Exotic, Object, Value};
use std::{cell::Ref, rc::Rc};

/// Straight-line function body. Evaluate bindings once in order, including unused ones.
/// A host must prove the semantics of every operation it accepts (including implicit
/// property reads, coercions and promise jobs) before substituting native execution.
#[derive(Debug, Clone, PartialEq)]
pub struct HostFunctionPlan {
    pub is_async: bool,
    pub bindings: Vec<HostExpr>,
    pub result: HostExpr,
}

/// A restricted syntax tree. Local indices refer to earlier entries in the bindings
/// vector. A member call retains its receiver. And and Cond short-circuit.
#[derive(Debug, Clone, PartialEq)]
pub enum HostExpr {
    Arg(usize),
    Local(usize),
    Global(String),
    Str(String),
    Num(f64),
    Bool(bool),
    Null,
    Object(Vec<(String, HostExpr)>),
    Member(Box<HostExpr>, String),
    Call(Box<HostExpr>, Vec<HostExpr>),
    New(Box<HostExpr>, Vec<HostExpr>),
    Await(Box<HostExpr>),
    Add(Box<HostExpr>, Box<HostExpr>),
    StrictEq(Box<HostExpr>, Box<HostExpr>),
    And(Box<HostExpr>, Box<HostExpr>),
    Cond(Box<HostExpr>, Box<HostExpr>, Box<HostExpr>),
}

// Only receivers whose observable own descriptors live in Props. ic_plain additionally
// excludes side-table exotics such as module namespaces and typed arrays.
fn ordinary(value: &Value) -> Option<Ref<'_, Object>> {
    let object = value.as_obj()?.try_borrow().ok()?;
    (object.ic_plain.get()
        && matches!(
            object.exotic,
            Exotic::None
                | Exotic::Array
                | Exotic::ArrayIterator(_)
                | Exotic::BuiltinSlots(_)
                | Exotic::StrWrap(_)
                | Exotic::BoolWrap(_)
                | Exotic::NumWrap(_)
                | Exotic::SymWrap(_)
                | Exotic::BigIntWrap(_)
        ))
    .then_some(object)
}

impl Interp {
    /// Outer None means unsupported receiver or accessor. Inner None means absent.
    pub fn host_own_data(&self, object: &Value, key: &str) -> Option<Option<Value>> {
        let object = ordinary(object)?;
        match object.props.get(key) {
            None => Some(None),
            Some(p) if !p.accessor() => Some(Some(p.value())),
            _ => None,
        }
    }

    /// Raw own descriptor snapshot, including opaque symbol keys, in own-key order.
    /// Entries contain key, value or getter, setter (undefined for data), and flags
    /// (accessor 1, writable 2, enumerable 4, configurable 8). No getters are invoked.
    #[allow(clippy::type_complexity)]
    pub fn host_own_snapshot(&self, object: &Value) -> Option<Vec<(String, Value, Value, u8)>> {
        let object = ordinary(object)?;
        object
            .props
            .ordered_keys()
            .into_iter()
            .map(|key| {
                let p = object.props.get(&key)?;
                let flags = u8::from(p.accessor())
                    | u8::from(p.writable()) << 1
                    | u8::from(p.enumerable()) << 2
                    | u8::from(p.configurable()) << 3;
                let value = if p.accessor() {
                    p.getter().cloned().unwrap_or_default()
                } else {
                    p.value()
                };
                Some((
                    key.to_string(),
                    value,
                    p.setter().cloned().unwrap_or_default(),
                    flags,
                ))
            })
            .collect()
    }

    /// Inspect the prototype without invoking a proxy trap. Null ends the chain.
    pub fn host_prototype(&self, object: &Value) -> Option<Value> {
        Some(
            ordinary(object)?
                .proto
                .clone()
                .map_or(Value::Null, Value::Obj),
        )
    }

    /// True only for two references to the same object.
    pub fn host_same_object(&self, a: &Value, b: &Value) -> bool {
        matches!((a, b), (Value::Obj(a), Value::Obj(b)) if Rc::ptr_eq(a, b))
    }

    /// Resolve a global own data property, declining lexical shadows.
    pub fn host_global_data(&self, name: &str) -> Option<Value> {
        if self.global_env.try_borrow().ok()?.vars.contains_key(name) {
            return None;
        }
        self.host_own_data(&Value::Obj(self.global.clone()), name)?
    }

    /// Inspect an unwrapped JS function without executing it. Every allowed free name
    /// must resolve directly to its trusted global object in this realm. Repeat this
    /// check after arbitrary JS executes, since eval can introduce new bindings.
    pub fn host_function_plan(
        &self,
        handler: &Value,
        globals: &[(&str, &Value)],
    ) -> Option<HostFunctionPlan> {
        let object = ordinary(handler)?;
        let Callable::User(user) = &object.call else {
            return None;
        };
        let func = &user.func;
        if func.is_generator
            || self
                .class_info
                .contains_key(&(Rc::as_ptr(handler.as_obj()?) as usize))
        {
            return None;
        }
        for &(name, expected) in globals {
            if matches!(name, "arguments" | "eval")
                || func.name.as_deref() == Some(name)
                || !self.host_same_object(&self.host_global_data(name)?, expected)
            {
                return None;
            }
        }
        let mut env = user.env.clone();
        while !Rc::ptr_eq(&env, &self.global_env) {
            let parent = {
                let scope = env.try_borrow().ok()?;
                if scope.under_with
                    || scope.with_obj.is_some()
                    || globals
                        .iter()
                        .any(|(name, _)| scope.vars.contains_key(name))
                {
                    return None;
                }
                scope.parent.clone()?
            };
            env = parent;
        }
        let mut builder = Builder {
            names: Vec::new(),
            bindings: Vec::new(),
            remaining: 512,
        };
        for &(name, _) in globals {
            builder.define(name, HostExpr::Global(name.into()))?;
        }
        for (i, param) in func.params.iter().enumerate() {
            let Pattern::Ident(name) = &param.pattern else {
                return None;
            };
            if param.rest || param.default.is_some() {
                return None;
            }
            builder.define(name, HostExpr::Arg(i))?;
        }
        let (Stmt::Return(Some(result)), stmts) = func.body.split_last()? else {
            return None;
        };
        for stmt in stmts {
            let Stmt::VarDecl {
                kind: DeclKind::Const,
                decls,
            } = stmt
            else {
                return None;
            };
            for (pattern, init) in decls {
                let value = builder.expr(init.as_ref()?, 0)?;
                let index = builder.bindings.len();
                builder.bindings.push(value);
                match pattern {
                    Pattern::Ident(name) => builder.define(name, HostExpr::Local(index))?,
                    Pattern::Object(pat) if pat.rest.is_none() && !pat.props.is_empty() => {
                        for p in &pat.props {
                            let Pattern::Ident(name) = &p.value else {
                                return None;
                            };
                            if p.default.is_some() {
                                return None;
                            }
                            builder.define(name, HostExpr::Local(builder.bindings.len()))?;
                            builder.bindings.push(HostExpr::Member(
                                Box::new(HostExpr::Local(index)),
                                key(&p.key)?,
                            ));
                        }
                    }
                    _ => return None,
                }
            }
        }
        let result = builder.expr(result, 0)?;
        Some(HostFunctionPlan {
            is_async: func.is_async,
            bindings: builder.bindings,
            result,
        })
    }
}

// Avoid transporting the engine's internal surrogate encoding to native consumers.
fn literal(value: &str) -> Option<String> {
    (!value.chars().any(|c| crate::jstr::smuggled(c).is_some())).then(|| value.to_owned())
}

fn key(key: &PropKey) -> Option<String> {
    let name = match key {
        PropKey::Ident(name) => name.as_str(),
        PropKey::Str(name) => name.as_ref(),
        _ => return None,
    };
    if name == "__proto__" || Interp::is_sym_key(name) || Interp::is_private_key(name) {
        return None;
    }
    literal(name)
}

struct Builder {
    names: Vec<(String, HostExpr)>,
    bindings: Vec<HostExpr>,
    remaining: usize,
}

impl Builder {
    // Reject collisions with trusted names even for a later declaration (TDZ).
    fn define(&mut self, name: &str, value: HostExpr) -> Option<()> {
        self.remaining = self.remaining.checked_sub(1)?;
        if self.names.iter().any(|(n, _)| n == name) {
            return None;
        }
        self.names.push((name.to_owned(), value));
        Some(())
    }

    fn args(&mut self, args: &[ArrayElem], depth: usize) -> Option<Vec<HostExpr>> {
        args.iter()
            .map(|arg| match arg {
                ArrayElem::Item(e) => self.expr(e, depth),
                _ => None,
            })
            .collect()
    }

    fn expr(&mut self, expr: &Expr, depth: usize) -> Option<HostExpr> {
        use HostExpr as H;
        self.remaining = self.remaining.checked_sub(1)?;
        if depth >= 48 {
            return None;
        }
        let next = depth + 1;
        let mut sub = |e: &Expr| self.expr(e, next).map(Box::new);
        Some(match expr {
            Expr::Paren(e) => return self.expr(e, next),
            Expr::Ident(name) => self
                .names
                .iter()
                .find(|(n, _)| n == name.as_str())?
                .1
                .clone(),
            Expr::Num(n) => H::Num(*n),
            Expr::Str(s) => H::Str(literal(s.as_str())?),
            Expr::Bool(b) => H::Bool(*b),
            Expr::Null => H::Null,
            Expr::Object(fields) => {
                let mut out = Vec::new();
                for field in fields {
                    let PropDef::KeyValue { key: k, value } = field else {
                        return None;
                    };
                    let name = key(k)?;
                    if out.iter().any(|(n, _)| n == &name) {
                        return None;
                    }
                    out.push((name, self.expr(value, next)?));
                }
                H::Object(out)
            }
            Expr::Member {
                obj,
                prop,
                optional: false,
                ..
            } if !prop.starts_with('#') => H::Member(sub(obj)?, literal(prop)?),
            Expr::Call {
                callee,
                args,
                optional: false,
            } => H::Call(sub(callee)?, self.args(args, next)?),
            Expr::New { callee, args } => H::New(sub(callee)?, self.args(args, next)?),
            Expr::Await(e) => H::Await(sub(e)?),
            Expr::Binary { op, left, right } if **op == "+" => H::Add(sub(left)?, sub(right)?),
            Expr::Binary { op, left, right } if **op == "===" => {
                H::StrictEq(sub(left)?, sub(right)?)
            }
            Expr::Logical { op, left, right } if **op == "&&" => H::And(sub(left)?, sub(right)?),
            Expr::Cond { test, cons, alt } => H::Cond(sub(test)?, sub(cons)?, sub(alt)?),
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Engine;

    fn eval(engine: &mut Engine, source: &str) -> Value {
        engine
            .eval_value(source)
            .unwrap()
            .ok()
            .unwrap_or_else(|| panic!("threw: {source}"))
    }

    #[test]
    fn lowers_bindings_in_evaluation_order() {
        use HostExpr as H;
        let mut engine = Engine::new();
        let json = eval(&mut engine, "JSON");
        let handler = eval(
            &mut engine,
            "async x => { const {title: t, n} = await x.read(); return JSON.stringify({t, n}); }",
        );
        let plan = engine
            .ctx()
            .host_function_plan(&handler, &[("JSON", &json)])
            .unwrap();
        assert!(plan.is_async);
        assert_eq!(
            plan.bindings,
            vec![
                H::Await(Box::new(H::Call(
                    Box::new(H::Member(Box::new(H::Arg(0)), "read".into())),
                    vec![]
                ))),
                H::Member(Box::new(H::Local(0)), "title".into()),
                H::Member(Box::new(H::Local(0)), "n".into()),
            ]
        );
        assert_eq!(
            plan.result,
            H::Call(
                Box::new(H::Member(
                    Box::new(H::Global("JSON".into())),
                    "stringify".into()
                )),
                vec![H::Object(vec![
                    ("t".into(), H::Local(1)),
                    ("n".into(), H::Local(2))
                ])]
            )
        );
    }

    #[test]
    fn guards_reject_shadows_and_recheck_global_identity() {
        let mut engine = Engine::new();
        let ctor = eval(&mut engine, "Object");
        let globals = [("Object", &ctor)];
        let handler = eval(&mut engine, "x => new Object(x.y === 'z' && x.ok ? 1 : 0)");
        assert!(engine
            .ctx()
            .host_function_plan(&handler, &globals)
            .is_some());
        for source in [
            "Object => new Object()",
            "(function Object(){return new Object()})",
            "((Object) => () => new Object())(Object)",
            "() => {const x=Object, Object=1; return x}",
            "(() => {with({}) {return () => new Object()}})()",
            "() => {globalThis.hits++; return new Object()}",
            "(x = sideEffect()) => 1",
            "x => ({get value(){return x}})",
            "x => ({__proto__: x})",
            "x => x?.y",
            "x => x(...[])",
            "(x => x).bind(null)",
            "(function*(){return 1})",
            "(class C {constructor(){return new Object()}})",
        ] {
            let f = eval(&mut engine, source);
            assert!(
                engine.ctx().host_function_plan(&f, &globals).is_none(),
                "{source}"
            );
        }
        eval(&mut engine, "globalThis.Object = function(){}");
        assert!(engine
            .ctx()
            .host_function_plan(&handler, &globals)
            .is_none());
        eval(&mut engine, "let Object = globalThis.Object");
        assert!(engine.ctx().host_global_data("Object").is_none());
    }

    #[test]
    fn reads_neither_getters_nor_proxy_traps() {
        let mut engine = Engine::new();
        let array = eval(&mut engine, "let hits=0; let a=[4]; Object.defineProperty(a, 'x', {get(){hits++}}); a[Symbol.iterator]=null; a");
        assert!(matches!(
            engine.ctx().host_own_data(&array, "0"),
            Some(Some(Value::Num(4.0)))
        ));
        assert!(matches!(
            engine.ctx().host_own_data(&array, "other"),
            Some(None)
        ));
        assert!(engine.ctx().host_own_data(&array, "x").is_none());
        let snap = engine.ctx().host_own_snapshot(&array).unwrap();
        assert_eq!(snap.len(), 4);
        assert_eq!(snap[2].0, "x");
        assert_eq!(snap[2].3, 1);
        let proxy = eval(&mut engine, "new Proxy(a,{getPrototypeOf(){hits++},ownKeys(){hits++},getOwnPropertyDescriptor(){hits++}})");
        assert!(engine.ctx().host_prototype(&proxy).is_none());
        assert!(engine.ctx().host_own_snapshot(&proxy).is_none());
        assert!(engine.ctx().host_own_data(&proxy, "x").is_none());
        let handler = eval(&mut engine, "() => new Map()");
        let map = eval(&mut engine, "Map");
        eval(
            &mut engine,
            "Object.defineProperty(globalThis,'Map',{get(){hits++}})",
        );
        assert!(engine
            .ctx()
            .host_function_plan(&handler, &[("Map", &map)])
            .is_none());
        assert!(matches!(eval(&mut engine, "hits"), Value::Num(0.0)));
    }
}
