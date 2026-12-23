//! Array construction from owned builtin values or moved JIT operands.
use super::Interp;
use crate::value::{Exotic, Object, Property, Props, Value};
use std::sync::OnceLock;

impl Interp {
    pub(crate) fn compact_builtin_arrays() -> bool {
        static COMPACT: OnceLock<bool> = OnceLock::new();
        *COMPACT.get_or_init(|| std::env::var_os("LUMEN_NO_COMPACT_BUILTIN_ARRAYS").is_none())
    }

    /// Build a fresh entry without a temporary heap vector for the two values.
    pub(crate) fn make_entry_pair(&self, key: Value, value: Value) -> Value {
        if !Self::compact_builtin_arrays() {
            return self.make_array(vec![key, value]);
        }
        let props = Props::packed_array_from_values([key, value].into_iter());
        Value::Obj(Object::new_with_parts(
            Some(self.array_proto.clone()),
            props,
            Exotic::Array,
        ))
    }

    pub fn make_array(&self, items: Vec<Value>) -> Value {
        let len = items.len();
        let numeric = len > 32 && items.iter().all(|v| matches!(v, Value::Num(_)));
        if Self::compact_builtin_arrays() {
            let props = if len == 0 || numeric {
                Props::dense_numeric_array(items)
            } else {
                #[cfg(test)]
                COMPACT_ARRAYS.with(|n| n.set(n.get() + 1));
                Props::packed_builtin_array(items.into_iter())
            };
            return Value::Obj(Object::new_with_parts(
                Some(self.array_proto.clone()),
                props,
                Exotic::Array,
            ));
        }
        let obj = Object::new(Some(self.array_proto.clone()));
        {
            let mut b = obj.borrow_mut();
            b.props.mark_array();
            b.props.reserve_dense_exact(len, numeric);
        }
        obj.borrow_mut().exotic = Exotic::Array;
        {
            let mut b = obj.borrow_mut();
            // Install metadata before elements: a missing named lookup on a large dense
            // map would otherwise build a redundant string-key index.
            b.props.insert(
                "length",
                Property::data(Value::Num(len as f64), true, false, false),
            );
            for v in items {
                b.props.push_dense(Property::plain(v));
            }
        }
        Value::Obj(obj)
    }

    /// Build an array by moving `len` initialized values directly from a JIT operand stack.
    ///
    /// # Safety
    /// `items` must point to `len` live, non-overlapping `Value`s. This method consumes every
    /// value exactly once; the caller must reset its stack pointer to `items` before returning.
    pub(crate) unsafe fn make_array_from_raw(&self, items: *mut Value, len: usize) -> Value {
        if len <= 32 {
            let obj = Object::new_with_parts(
                Some(self.array_proto.clone()),
                unsafe { Props::packed_array_from_raw(items, len) },
                Exotic::Array,
            );
            return Value::Obj(obj);
        }
        let obj = Object::new(Some(self.array_proto.clone()));
        let numeric = (0..len).all(|k| matches!(unsafe { &*items.add(k) }, Value::Num(_)));
        {
            let mut b = obj.borrow_mut();
            b.props.mark_array();
            b.props.reserve_dense_exact(len, numeric);
            b.exotic = Exotic::Array;
            b.props.insert(
                "length",
                Property::data(Value::Num(len as f64), true, false, false),
            );
            for k in 0..len {
                b.props
                    .push_dense(Property::plain(unsafe { items.add(k).read() }));
            }
        }
        Value::Obj(obj)
    }
}

#[cfg(test)]
thread_local! {
    static COMPACT_ARRAYS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests {
    use crate::{bytecode::Tier, value::Value, Completion, Engine};

    fn eval(engine: &mut Engine, source: &str) {
        match engine.eval(source, false).unwrap() {
            Completion::Value(_) => {}
            Completion::Throw { name, message } => panic!("{name}: {message}"),
        }
    }

    #[test]
    fn large_builtin_string_arrays_preserve_reflection_mutation_and_gc() {
        for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(0);
            for len in [33, 65, 257, 4096] {
                let array = engine.interp.make_array(
                    (0..len)
                        .map(|n| Value::from_string(n.to_string()))
                        .collect(),
                );
                crate::value::set_data(&engine.interp.global, "a", array);
                eval(
                    &mut engine,
                    &format!(
                        r#"
                    function assert(v){{if(!v)throw new Error('large builtin array');}}
                    assert(Array.isArray(a)&&Object.getPrototypeOf(a)===Array.prototype);
                    assert(a.length==={len});
                    var keys=Object.keys(a), names=Object.getOwnPropertyNames(a);
                    assert(keys.length==={len}&&names.length==={len}+1&&names[{len}]==='length');
                    for(var j=0;j<{len};j++){{
                        assert(keys[j]===String(j)&&a[j]===String(j));
                        var p=Object.getOwnPropertyDescriptor(a,String(j));
                        assert(p.value===String(j)&&p.writable&&p.enumerable&&p.configurable);
                    }}
                    var child={{value:7}};child.parent=a;a[1]=child;a.note=child;
                    child=null;$262.gc();assert(a[1]===a.note&&a[1].parent===a);
                    var gets=0;Object.defineProperty(a,'2',{{get:function(){{gets++;return a.note;}},configurable:true}});
                    assert(a[2]===a.note&&gets===1);
                    delete a[3];assert(!Object.prototype.hasOwnProperty.call(a,'3'));
                    a[{len}+10000]='far';assert(a.length==={len}+10001);
                    delete a[{len}+10000];a.length={len};
                    a.push(a.note);assert(a[{len}]===a.note);
                    Object.defineProperty(a,String({len}-1),{{configurable:false}});
                    assert(!Reflect.set(a,'length',1)&&a.length==={len});
                    assert(a[1]===a.note&&a[{len}]===undefined);
                    Object.freeze(a);assert(!Reflect.set(a,'0','changed'));
                    $262.gc();assert(a[1]===a.note&&a[2]===a.note);
                "#
                    ),
                );
            }
        }
    }

    #[test]
    fn numeric_arrays_are_fresh_in_the_active_realm_across_the_packed_boundary() {
        let mut engine = Engine::new();
        engine.set_tier(Tier::Jit);
        engine.set_tier_threshold(0);
        let i = &mut engine.interp;
        let child = i.create_realm();
        let parent = i.snapshot_realm();
        let realm = i.realms[&i.object_addr(&child).unwrap()].snapshot_clone();
        i.restore_realm(&realm);
        for len in [32, 33, 64] {
            for name in ["a", "b"] {
                let mut values = vec![Value::Num(1.0); len];
                values[0] = Value::Num(-0.0);
                values[1] = Value::Num(f64::NAN);
                let array = i.make_array(values);
                assert!(i.member_set(&child, name, array).is_ok());
            }
            let result = i.eval_in_realm(
                &child,
                r#"
                (function(){
                    if(a===b || Object.getPrototypeOf(a)!==Array.prototype) return false;
                    if(!Object.is(a[0],-0) || !Number.isNaN(a[1])) return false;
                    function sum(x){let s=0; for(let k=2;k<x.length;k++)s+=x[k];return s}
                    for(let j=0;j<100;j++) if(sum(a)!==a.length-2) return false;
                    a[2]=7;
                    if(sum(a)!==a.length+4 || b[2]!==1) return false;
                    delete a[2];
                    if(2 in a || !Number.isNaN(sum(a))) return false;
                    a[2]={value:42};
                    a.length=3;
                    return a[2].value===42 && !(3 in a) && b.length>3
                })()
            "#,
            );
            assert!(matches!(result, Ok(Value::Bool(true))));
        }
        i.restore_realm(&parent);
    }

    #[test]
    fn builtin_array_boundaries_preserve_reflection_growth_and_gc_edges() {
        for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(0);
            eval(
                &mut engine,
                "function assert(v){if(!v)throw new Error('builtin array');}",
            );
            for len in [0, 1, 2, 10, 11, 32, 33, 128, 4096] {
                super::COMPACT_ARRAYS.with(|n| n.set(0));
                let value = engine
                    .interp
                    .make_array((0..len).map(|n| Value::Num(n as f64)).collect());
                let enabled = std::env::var_os("LUMEN_NO_COMPACT_BUILTIN_ARRAYS").is_none();
                assert_eq!(
                    super::COMPACT_ARRAYS.with(|n| n.get()),
                    usize::from(enabled && (1..=32).contains(&len))
                );
                crate::value::set_data(&engine.interp.global, "a", value);
                eval(
                    &mut engine,
                    &format!(
                        r#"
                    assert(Array.isArray(a)&&Object.getPrototypeOf(a)===Array.prototype);
                    assert(a.length==={len}&&Object.keys(a).length==={len});
                    assert(Object.getOwnPropertyNames(a)[{len}]==='length');
                    var d=Object.getOwnPropertyDescriptor(a,'length');
                    assert(d.value==={len}&&d.writable&&!d.enumerable&&!d.configurable);
                    for(var j=0;j<{len};j++){{
                        var p=Object.getOwnPropertyDescriptor(a,String(j));
                        assert(p.value===j&&p.writable&&p.enumerable&&p.configurable);
                    }}
                    var child={{value:7}};a.push(child);a.note=child;child=null;$262.gc();
                    assert(a[{len}]===a.note&&a.note.value===7);
                    while(a.length<40)a.push(a.note);
                    assert(a[Math.max(39,{len})]===a.note);
                    delete a[0];assert(!Object.prototype.hasOwnProperty.call(a,'0'));
                    var gets=0;Object.defineProperty(a,'0',{{get:function(){{gets++;return a.note;}},configurable:true}});
                    assert(a[0]===a.note&&gets===1);
                    a.length=1;$262.gc();assert(a.length===1&&a.note.value===7);
                "#
                    ),
                );
            }
        }
    }

    #[test]
    fn regexp_capture_arrays_keep_descriptors_indices_and_unicode_values() {
        for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(0);
            super::COMPACT_ARRAYS.with(|n| n.set(0));
            eval(
                &mut engine,
                r#"
                function assert(v){if(!v)throw new Error('capture arrays');}
                function match(){return /(a)(b)?/d.exec('za');}
                for(var k=0;k<80;k++){
                    var m=match();
                    assert(m.length===3&&m[0]==='a'&&m[1]==='a'&&m[2]===undefined);
                    assert(m.index===1&&m.input==='za'&&m.groups===undefined);
                    assert(Object.keys(m).join(',')==='0,1,2,index,input,groups,indices');
                    assert(m.indices.length===3&&m.indices[0][0]===1&&m.indices[0][1]===2);
                    assert(m.indices[1][0]===1&&m.indices[1][1]===2&&m.indices[2]===undefined);
                    assert(m.indices[0]!==m.indices[1]);
                    m.indices[0].push({keep:9});$262.gc();assert(m.indices[0][2].keep===9);
                    var p=Object.getOwnPropertyDescriptor(m,'indices');
                    assert(p.writable&&p.enumerable&&p.configurable);
                }
                var u=/(.)(.)/du.exec('x😀z');
                assert(u[1]==='x'&&u[2]==='😀'&&u.indices[2][0]===1&&u.indices[2][1]===3);
                var halves=/(.)(.)/d.exec('😀');
                assert(halves[1].charCodeAt(0)===0xd83d&&halves[2].charCodeAt(0)===0xde00);
                var pieces='a,b,c'.split(',');assert(pieces.join('|')==='a|b|c');
                assert(Object.entries({a:1,b:2})[1][1]===2);
            "#,
            );
            let hits = super::COMPACT_ARRAYS.with(|n| n.get());
            if std::env::var_os("LUMEN_NO_COMPACT_BUILTIN_ARRAYS").is_none() {
                assert!(hits >= 320, "missing builtin array coverage: {hits}");
            } else {
                assert_eq!(hits, 0);
            }
        }
    }
}
