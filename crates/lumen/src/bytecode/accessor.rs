//! Inline a complete, already compiled accessor only when its body cannot
//! observe a frame or execute JavaScript. Every miss precedes the first write.
use super::{Interp, Op, Tier, Value};
use crate::ast::Pattern;
use crate::value::{Callable, Exotic};

impl Interp {
    pub(crate) fn try_field_accessor(
        &self,
        callee: &Value,
        this: &Value,
        args: &[Value],
    ) -> Option<Value> {
        if self.tier == Tier::Interp || self.multi_realm() {
            return None;
        }
        let target = callee.as_obj()?.try_borrow().ok()?;
        let Callable::User(user) = &target.call else {
            return None;
        };
        let function = &user.func;
        // Concise methods exclude constructors. Arrows use lexical this.
        if !target.ic_plain.get()
            || !function.is_method
            || function.is_arrow
            || function.is_async
            || function.is_generator
            || function.body.native.is_some()
            || user.env.borrow().under_with
            || super::jit_opstat_enabled()
            || super::jit_callstat_enabled()
        {
            return None;
        }
        let chunk = function.code.get()?.as_ref()?;
        if function.params.len() != args.len()
            || function.params.first().is_some_and(|param| {
                param.default.is_some() || param.rest || !matches!(param.pattern, Pattern::Ident(_))
            })
        {
            return None;
        }
        let mut receiver = this.as_obj()?.try_borrow_mut().ok()?;
        if !receiver.ic_plain.get() || !matches!(receiver.exotic, Exotic::None) {
            return None;
        }
        let read = |n: u32| {
            let p = receiver.props.get(&chunk.names[n as usize])?;
            (!p.accessor()).then(|| p.value())
        };
        let result = match (args, chunk.ops.as_slice()) {
            ([], [Op::GetPropThis(n, _), Op::Return, Op::ReturnUndef]) => read(*n)?,
            ([], [Op::GetPropThis(n, _), Op::Const(k), Op::Add, Op::Return, Op::ReturnUndef]) => {
                let (Value::Num(x), Value::Num(y)) = (read(*n)?, &chunk.consts[*k as usize]) else {
                    return None;
                };
                Value::Num(x + y)
            }
            ([value], [Op::LoadLocal(0), Op::SetPropThisDrop(n, _), Op::ReturnUndef]) => {
                let p = receiver.props.get_mut(&chunk.names[*n as usize])?;
                if p.accessor() || !p.writable() {
                    return None;
                }
                p.set_value(value.clone());
                Value::Undefined
            }
            _ => return None,
        };
        #[cfg(test)]
        HITS.with(|n| n.set(n.get() + 1));
        Some(result)
    }
}

#[cfg(test)]
thread_local! { static HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

#[test]
fn field_accessors_recheck_live_receivers_and_descriptors() {
    use crate::{Completion, Engine};
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    engine.set_tier_threshold(0);
    HITS.with(|n| n.set(0));
    let result = engine
        .eval(
            r#"
        function exercise() {
            const proto = {get x(){return this.value + 1},set x(v){this.value = v}};
            const obj = Object.create(proto);
            obj.value = 1;
            for (let i = 0; i < 100; i++) obj.x += 1;
            if (obj.value !== 201) throw 'wrong receiver';
            let effects = 0;
            obj.value = {valueOf(){ effects++; return 9 }};
            if (obj.x !== 10 || effects !== 1) throw 'coercion';
            Object.defineProperty(obj,'value',{
                get(){ effects++; return 3 },
                set(v){ effects += v }, configurable:true
            });
            obj.x += 2;
            if (effects !== 8) throw 'nested accessors';
            Object.defineProperty(obj,'value',{value:4,writable:false});
            obj.x = 99;
            if (obj.x !== 5) throw 'non-writable';
            Object.defineProperty(proto,'x',{get(){ throw 'changed' }});
            try { obj.x; throw 'stale' } catch(e) { if(e !== 'changed') throw e }
            return effects;
        }
        exercise()
    "#,
            false,
        )
        .unwrap();
    assert!(matches!(result, Completion::Value(ref v) if v == "8"));
    assert!(HITS.with(|n| n.get()) > 150);
}

#[test]
fn native_accessors_can_reenter_and_replace_themselves() {
    use crate::{execution::ExecutionControl, Completion, Engine};
    use std::rc::Rc;
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    engine.set_tier_threshold(0);
    let i = &mut engine.interp;
    i.set_execution_control(ExecutionControl::default());
    let node = Value::Obj(i.new_object());
    let get = i.new_native_fn(
        "get x",
        0,
        Rc::new(|i, this, _| i.member_get(&this, "value")),
    );
    let set = i.new_native_fn(
        "set x",
        1,
        Rc::new(|i, this, args| {
            i.member_set(&this, "value", args[0].clone())?;
            Ok(Value::Undefined)
        }),
    );
    i.define_accessor_value(&node, "x", Some(get), Some(set), true);
    assert!(i.member_set(&i.global_this(), "node", node).is_ok());
    let result = engine
        .eval(
            r#"
        function put(o, n){ o.x = n; return o.x }
        for (let k = 0; k < 100; k++) if (put(node,k) !== k) throw 'own';
        const foreign = $262.createRealm().global;
        Object.defineProperty(node,'list',{get:foreign.Array});
        if (Object.getPrototypeOf(node.list) !== foreign.Array.prototype) throw 'wrong realm';
        function C() { this.n = node.x; this.target = new.target }
        const instance = new C();
        if (instance.n !== 99 || instance.target !== C) throw 'constructor state';
        const child = Object.create(node);
        if (put(child,7) !== 7 || node.value !== 99) throw 'inherited';
        Object.defineProperty(node,'value',{get(){throw 'unreachable'},set(v){
            Object.defineProperty(this,'x',{value:v + 10, writable:true});
        }});
        if (put(node,5) !== 15) throw 'replacement';
        put(node,3)
    "#,
            false,
        )
        .unwrap();
    assert!(matches!(result, Completion::Value(ref v) if v == "3"));
}

#[test]
fn field_accessor_misses_observe_proxy_traps_and_strict_stores() {
    use crate::{Completion, Engine};
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    engine.set_tier_threshold(0);
    let result = engine
        .eval(
            r#"
        class C {
            get x(){return this.value}
            set x(v){this.value = v}
        }
        let c = new C();
        c.value = 0;
        function put(o,v) { o.x = v; return o.x }
        for (let k=0; k<50; k++) put(c,k);
        let actions = [];
        const p = new Proxy(c,{
            get(t,k,r) { actions.push('read '+k); return Reflect.get(t,k,r) },
            set(t,k,v,r) { actions.push('write '+k); return Reflect.set(t,k,v,r) }
        });
        if (put(p,42) !== 42 || actions.join() !== 'write x,write value,read x,read value')
            throw 'wrong trap order';
        Object.freeze(c);
        try { put(c,5); throw 'read-only' } catch(e) { if (!(e instanceof TypeError)) throw e }
        c.value
    "#,
            false,
        )
        .unwrap();
    assert!(matches!(result, Completion::Value(ref v) if v == "42"));
}

#[test]
fn accessor_parameter_initializers_run_for_each_store() {
    use crate::{Completion, Engine};
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    engine.set_tier_threshold(0);
    let result = engine
        .eval(
            r#"
        let effects = 0;
        const obj = {
            value:0,
            set x(v = ++effects) { this.value = v },
            set y({v}) { this.value = v }
        };
        const src = {get v(){return ++effects}};
        function update() {
            for (let k = 0; k < 50; k++) {
                obj.x = undefined;
                if (obj.value !== k*2+1) throw 'initializer';
                obj.y = src;
                if (obj.value !== k*2+2) throw 'destructuring';
            }
            return effects;
        }
        update()
    "#,
            false,
        )
        .unwrap();
    assert!(matches!(result, Completion::Value(ref v) if v == "100"));
}
