//! Dependencies of the server's native request/response path. Capture the pristine
//! realm once, before application code runs. Recheck only when entering an idle
//! interval during which no JS can run. A failed check always means JS dispatch.
use std::rc::Rc;

use lumen_host::{AsyncLifecycle, Ctx, Value};

// Include the Web classes closed over by the glue as well as globals looked up
// dynamically. Even a string body tests instanceof against several Web classes.
const GLOBALS: &[&str] = &[
    "Response",
    "Request",
    "Headers",
    "TextEncoder",
    "TextDecoder",
    "URL",
    "URLSearchParams",
    "Blob",
    "FormData",
    "ReadableStream",
    "Object",
    "Array",
    "String",
    "Number",
    "Boolean",
    "Function",
    "Set",
    "Map",
    "WeakMap",
    "WeakSet",
    "Promise",
    "RegExp",
    "ArrayBuffer",
    "SharedArrayBuffer",
    "Uint8Array",
    "DataView",
    "Symbol",
    "Reflect",
    "JSON",
];

struct ObjectGuard {
    object: Value,
    prototype: Value,
    // All own keys (including symbols), value/getter, setter and descriptor flags.
    properties: Vec<(String, Value, Value, u8)>,
}

struct Guards {
    globals: Vec<(&'static str, Value)>,
    objects: Vec<ObjectGuard>,
    response: Value,
}

impl Guards {
    fn watch_chain(&mut self, ctx: &Ctx, mut object: Value) -> Option<()> {
        while !matches!(object, Value::Null) {
            if self
                .objects
                .iter()
                .any(|g| ctx.values_strict_equal(&g.object, &object))
            {
                break;
            }
            let prototype = ctx.host_prototype(&object)?;
            let properties = ctx.host_own_snapshot(&object)?;
            self.objects.push(ObjectGuard {
                object,
                prototype: prototype.clone(),
                properties,
            });
            object = prototype;
        }
        Some(())
    }

    fn new(ctx: &mut Ctx) -> Option<Self> {
        let mut guards = Self {
            globals: Vec::with_capacity(GLOBALS.len()),
            objects: Vec::new(),
            response: ctx.host_global_data("Response")?,
        };
        for &name in GLOBALS {
            let value = ctx.host_global_data(name)?;
            guards.watch_chain(ctx, value.clone())?;
            if let Some(proto) = ctx.host_own_data(&value, "prototype")? {
                guards.watch_chain(ctx, proto.clone())?;
                if name == "Array" {
                    // Duplicate request headers spread an array. The iterator's
                    // next() lives on a separate, publicly mutable prototype.
                    let values = ctx.host_own_data(&proto, "values")??;
                    let iterator = ctx.invoke(values, proto, &[]).ok()?;
                    guards.watch_chain(ctx, ctx.host_prototype(&iterator)?)?;
                }
            }
            guards.globals.push((name, value));
        }
        Some(guards)
    }

    fn valid(&self, ctx: &Ctx) -> bool {
        // SameValue includes NaN (Number.NaN) and distinguishes signed zero.
        let same = |a: &Value, b: &Value| match (a, b) {
            (Value::Num(a), Value::Num(b)) => a.to_bits() == b.to_bits(),
            _ => ctx.values_strict_equal(a, b),
        };
        self.globals.iter().all(|(name, old)| {
            ctx.host_global_data(name)
                .is_some_and(|value| same(old, &value))
        }) && self.objects.iter().all(|guard| {
            // Never use JS [[Get]] here. A newly installed accessor or proxy
            // must run only on the normal path, with the original receiver.
            ctx.host_prototype(&guard.object)
                .is_some_and(|proto| same(&guard.prototype, &proto))
                && ctx.host_own_snapshot(&guard.object).is_some_and(|now| {
                    now.len() == guard.properties.len()
                        && guard.properties.iter().zip(now).all(|(a, b)| {
                            a.0 == b.0 && a.3 == b.3 && same(&a.1, &b.1) && same(&a.2, &b.2)
                        })
                })
        })
    }
}

pub(crate) fn capture(ctx: &mut Ctx) {
    let guards = Guards::new(ctx).map(Rc::new);
    ctx.op_state().put(guards);
}

fn snapshot(ctx: &mut Ctx) -> Option<Rc<Guards>> {
    ctx.op_state().get::<Option<Rc<Guards>>>()?.clone()
}

pub(crate) fn response(ctx: &mut Ctx) -> Option<Value> {
    Some(snapshot(ctx)?.response.clone())
}

pub(crate) fn valid(ctx: &mut Ctx) -> bool {
    !ctx.promise_hooks_enabled()
        && !ctx
            .op_state()
            .get::<AsyncLifecycle>()
            .is_some_and(AsyncLifecycle::observation_enabled)
        && snapshot(ctx).is_some_and(|guards| guards.valid(ctx))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumen_host::{install, Completion, Engine};

    fn eval(engine: &mut Engine, script: &str) -> String {
        match engine.eval(script, false).unwrap() {
            Completion::Value(value) => value,
            Completion::Throw { name, message } => panic!("{name}: {message}"),
        }
    }

    #[test]
    fn rejects_mutated_dependencies_without_running_user_code() {
        let mut engine = Engine::new();
        install(&mut engine, &[crate::extension()]);
        capture(engine.ctx());
        assert!(valid(engine.ctx()));
        for (change, restore) in [
            ("globalThis.saved = Response.json; Response.json = () => 0", "Response.json = saved"),
            ("saved = JSON.stringify; JSON.stringify = () => 0", "JSON.stringify = saved"),
            ("saved = Request.prototype.json; Request.prototype.json = () => 0", "Request.prototype.json = saved"),
            ("Object.defineProperty(Object.prototype, 'status', {get(){ hits++ }, configurable:true})", "delete Object.prototype.status"),
            ("Object.prototype.then = () => hits++", "delete Object.prototype.then"),
            ("Array.prototype.toJSON = () => hits++", "delete Array.prototype.toJSON"),
            ("Object.defineProperty(Response, Symbol.hasInstance, {value: () => false, configurable:true})", "delete Response[Symbol.hasInstance]"),
            ("saved = Object.getPrototypeOf([].values()).next; Object.getPrototypeOf([].values()).next = () => 0", "Object.getPrototypeOf([].values()).next = saved"),
            ("saved = Object.getPrototypeOf(Headers.prototype); Object.setPrototypeOf(Headers.prototype, new Proxy({}, {get(){hits++}, ownKeys(){hits++}}))", "Object.setPrototypeOf(Headers.prototype, saved)"),
            ("saved = Response; Object.defineProperty(globalThis, 'Response', {get(){hits++}, configurable:true})", "Object.defineProperty(globalThis, 'Response', {value:saved, writable:true, configurable:true})"),
        ] {
            eval(&mut engine, "globalThis.hits = 0");
            // Returning the modified object would invoke proxy traps during result formatting.
            eval(&mut engine, &format!("{change}; void 0"));
            assert!(!valid(engine.ctx()), "{change}");
            assert_eq!(eval(&mut engine, "hits"), "0", "{change}");
            eval(&mut engine, restore);
            assert!(valid(engine.ctx()), "{restore}");
        }
        let init = response(engine.ctx()).unwrap();
        engine.ctx().op_state().put(AsyncLifecycle {
            init,
            observing: true,
            ..Default::default()
        });
        assert!(!valid(engine.ctx()));
    }
}
