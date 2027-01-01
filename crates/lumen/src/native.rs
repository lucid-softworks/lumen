//! Runtime ABI for whole-program native builds. Generated Rust owns control
//! flow. Dynamic operations use the same realm and coercions as the JS engine.
use crate::interpreter::{abrupt_value, new_scope, new_var_scope, Binding, Env, Interp};
use crate::value::Value;
use std::rc::Rc;

pub(crate) mod compile;
pub(crate) mod numbers;
pub(crate) mod properties;
pub use crate::interpreter::Abrupt;
pub use properties::{load_index, load_prop, store_prop};

pub fn thrown(e: Abrupt) -> Value {
    abrupt_value(e)
}
pub fn poll_numeric(c: &mut Interp) -> Result<(), Value> {
    c.gc_check().map_err(abrupt_value)
}
#[inline]
pub fn int32(n: f64) -> i32 {
    crate::eval::to_int32(n)
}

pub type Js = Result<Value, Value>;
pub struct Scope(Env);

impl Scope {
    pub fn enclosing(env: &Env) -> Self {
        Self(env.clone())
    }

    pub fn root(c: &Interp) -> Self {
        let scope = Self(new_var_scope(Some(c.global_env.clone())));
        scope.bind("this", Value::Undefined, false);
        scope
    }

    pub fn module(c: &mut Interp, key: &str) -> Self {
        let scope = Self::root(c);
        scope.bind("%importmeta%", c.build_import_meta(key), false);
        scope
    }

    pub fn child(&self) -> Self {
        Self(new_scope(Some(self.0.clone())))
    }

    pub fn iteration(&self, names: &[&str]) -> Self {
        let env = self.0.borrow();
        let next = new_scope(env.parent.clone());
        for name in names {
            next.borrow_mut()
                .vars
                .insert((*name).to_owned(), env.vars.get(name).unwrap().clone());
        }
        Self(next)
    }

    pub fn bind(&self, name: &str, value: Value, mutable: bool) {
        self.0
            .borrow_mut()
            .vars
            .insert(name.to_owned(), Binding::data(value, mutable, true));
    }

    pub fn var(&self, name: &str) {
        if self.0.borrow().vars.get(name).is_none() {
            self.bind(name, Value::Undefined, true);
        }
    }
    pub fn reserve(&self, name: &str) {
        self.0.borrow_mut().vars.insert(
            name.to_owned(),
            Binding::data(Value::Undefined, false, false),
        );
    }

    pub fn import(&self, local: &str, other: &Self, name: &str) {
        let mut binding = Binding::data(Value::Undefined, false, true);
        binding.import_ref = Some(Box::new((other.0.clone(), name.into())));
        self.0.borrow_mut().vars.insert(local.to_owned(), binding);
    }

    pub fn get(&self, c: &mut Interp, name: &str) -> Js {
        c.get_var(name, &self.0).map_err(abrupt_value)
    }

    pub fn typeof_name(&self, c: &mut Interp, name: &str) -> Js {
        c.typeof_name_vm(name, &self.0).map_err(abrupt_value)
    }

    pub fn set(&self, c: &mut Interp, name: &str, value: Value) -> Js {
        c.assign_var(name, value.clone(), &self.0)
            .map_err(abrupt_value)?;
        Ok(value)
    }

    pub fn function(
        &self,
        c: &Interp,
        name: &str,
        params: &'static [&'static str],
        strict: bool,
        arrow: bool,
        named: bool,
        code: fn(&mut Interp, &Scope, &[Value]) -> Js,
    ) -> Value {
        let parent = if named {
            self.child()
        } else {
            Self(self.0.clone())
        };
        let closure = parent.0.clone();
        let func = c.new_native_fn(
            name,
            params.len(),
            Rc::new(move |c, this, args| {
                let scope = Scope(new_var_scope(Some(closure.clone())));
                if !arrow {
                    let this = match this {
                        Value::Null | Value::Undefined if !strict => c.global_this(),
                        Value::Obj(_) => this,
                        _ if !strict => crate::builtins::box_primitive_pub(c, this),
                        _ => this,
                    };
                    scope.bind("this", this, false);
                }
                let saved = std::mem::replace(&mut c.strict, strict);
                let result = code(c, &scope, args);
                c.strict = saved;
                result
            }),
        );
        if named {
            let mut binding = Binding::data(func.clone(), false, true);
            binding.strict_immutable = false;
            parent.0.borrow_mut().vars.insert(name.to_owned(), binding);
        }
        func
    }
}

pub fn checkpoint(c: &mut Interp) -> Result<(), Value> {
    c.gc_check_amortized().map_err(abrupt_value)
}

pub fn binary(c: &mut Interp, op: &str, a: Value, b: Value) -> Js {
    c.binary(op, a, b).map_err(abrupt_value)
}
pub fn unary(c: &mut Interp, op: &str, a: Value) -> Js {
    match op {
        "!" => Ok(Value::Bool(!c.to_boolean(&a))),
        "void" => Ok(Value::Undefined),
        "-" | "+" | "~" | "typeof" => c.eval_unary_vm(op, a).map_err(abrupt_value),
        _ => Err(c.make_error("SyntaxError", "unsupported native unary operator")),
    }
}
pub fn key(c: &mut Interp, v: Value) -> Result<String, Value> {
    c.to_property_key(&v).map_err(abrupt_value)
}
pub fn string(c: &mut Interp, v: Value) -> Js {
    c.to_string(&v).map(Value::Str).map_err(abrupt_value)
}
pub fn update(c: &mut Interp, value: Value, increment: bool) -> Result<(Value, Value), Value> {
    if let Value::BigInt(n) = value {
        let one = crate::bigint::JsBigInt::from_u64(1);
        let next = if increment { n.add(&one) } else { n.sub(&one) };
        return Ok((Value::BigInt(n), Value::BigInt(next)));
    }
    let old = c.to_number(&value).map_err(abrupt_value)?;
    Ok((
        Value::Num(old),
        Value::Num(if increment { old + 1. } else { old - 1. }),
    ))
}
pub fn object(c: &mut Interp, keys: &[&str], values: Vec<Value>) -> Value {
    let keys: Vec<_> = keys.iter().copied().map(Rc::from).collect();
    c.make_plain_object_vm(&keys, values)
}
pub fn enter(c: &mut Interp, esm: bool, code: fn(&mut Interp) -> Js) -> Js {
    let saved = std::mem::replace(&mut c.strict, esm);
    let previous_module = std::mem::replace(&mut c.native_module, esm);
    let result = code(c);
    c.native_module = previous_module;
    c.strict = saved;
    result
}

/// ABI for bodies that need the engine's activation records and module linker.
pub mod linked {
    pub use super::int32;
    pub use super::properties::{
        batch_calls, field_loop, indexed_binding, indexed_target, inline_number, inline_target,
        linked_get, linked_method,
    };
    pub fn poll_numeric(c: &mut Interp) -> Result<(), Abrupt> {
        c.gc_check()
    }
    use super::{Interp, Value};
    pub use crate::ast::{Expr, Stmt};
    pub use crate::interpreter::{Abrupt, Env};
    pub use crate::snapshot::aot::{Body, Code, Operation};
    pub type Flow = Result<Value, Abrupt>;
    pub fn block(c: &mut Interp, s: &Env, b: &[Stmt], code: Body) -> Flow {
        if !b.iter().any(crate::eval::block_declares_lexical) {
            return code(c, s, b);
        }
        let child = super::new_scope(Some(s.clone()));
        c.declare_block_lexicals(b, &child, true);
        c.run_list_with_entry(b, &child, Some(code))
    }
    pub fn poll(c: &mut Interp) -> Result<(), Abrupt> {
        c.gc_check()
    }
    pub fn read(c: &mut Interp, s: &Env, name: &str) -> Flow {
        c.get_var(name, s)
    }
    pub fn binary(c: &mut Interp, op: &str, a: Value, b: Value) -> Flow {
        c.binary(op, a, b)
    }
    pub fn wait(c: &mut Interp, v: Value) -> Flow {
        c.coro_await(v)
    }
    pub fn suspend(c: &mut Interp, v: Value, delegate: bool) -> Flow {
        c.yield_value(v, delegate)
    }
    pub fn ret(c: &mut Interp, v: Value) -> Flow {
        c.return_value(v, true)
    }
}
