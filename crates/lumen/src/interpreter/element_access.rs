//! Checked numeric element access for side-table-backed TypedArrays.

use super::Interp;
use crate::value::{Gc, Value};
use std::rc::Rc;

impl Interp {
    /// Read a numeric TypedArray key without materializing its property-key string.
    ///
    /// Returning `Some(undefined)` for a non-index numeric key is intentional: canonical
    /// numeric keys that are not valid integer indices are handled by TypedArray's integer-
    /// indexed exotic object and must not fall through to ordinary properties or prototypes.
    /// `ta_read` rechecks the live view length and backing buffer, so detached and resized views
    /// retain their existing behavior.
    pub(super) fn fast_typed_array_get(&mut self, object: &Gc, key: f64) -> Option<Value> {
        let info = self
            .typed_arrays
            .get(&(Rc::as_ptr(object) as usize))
            .copied()?;
        let index = numeric_index(key).unwrap_or(usize::MAX);
        #[cfg(target_arch = "x86_64")]
        self.remember_view(object, info);
        Some(self.ta_read(&info, index))
    }
}

fn numeric_index(key: f64) -> Option<usize> {
    (key.is_finite() && key >= 0.0 && key.trunc() == key).then_some(key as usize)
}

#[cfg(test)]
mod tests {
    use super::numeric_index;
    use crate::{bytecode::Tier, value::Value, Completion, Engine};

    #[test]
    fn numeric_keys_match_typed_array_index_boundaries() {
        assert_eq!(numeric_index(0.0), Some(0));
        assert_eq!(numeric_index(-0.0), Some(0));
        assert_eq!(numeric_index(1.0), Some(1));
        assert_eq!(numeric_index(1.5), None);
        assert_eq!(numeric_index(-1.0), None);
        assert_eq!(numeric_index(f64::NAN), None);
        assert_eq!(numeric_index(f64::INFINITY), None);
    }

    #[test]
    fn typed_reads_recheck_detachment_and_resizing() {
        for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(0);
            assert!(matches!(
                engine.eval(
                    "var ta=new Uint8Array(2);ta[0]=7;ta[1]=9;var fixed=new Uint8Array(new ArrayBuffer(4,{maxByteLength:8}),0,4);fixed[0]=3;",
                    false
                ),
                Ok(Completion::Value(_))
            ));
            let ta = engine
                .interp
                .global
                .borrow()
                .props
                .get("ta")
                .expect("ta global")
                .value();
            let fixed = engine
                .interp
                .global
                .borrow()
                .props
                .get("fixed")
                .expect("fixed global")
                .value();
            let ta = ta.as_obj().expect("typed array object");
            let fixed = fixed.as_obj().expect("fixed typed array object");
            assert!(matches!(
                engine.interp.fast_get_elem(ta, 0.0),
                Some(Value::Num(n)) if n == 7.0
            ));
            assert!(matches!(
                engine.interp.fast_get_elem(ta, 1.5),
                Some(Value::Undefined)
            ));
            assert!(matches!(
                engine.interp.fast_get_elem(ta, 2.0),
                Some(Value::Undefined)
            ));
            assert!(matches!(
                engine.eval("$262.detachArrayBuffer(ta.buffer);ta[0]", false),
                Ok(Completion::Value(_))
            ));
            assert!(matches!(
                engine.interp.fast_get_elem(ta, 0.0),
                Some(Value::Undefined)
            ));
            assert!(matches!(
                engine.eval("fixed.buffer.resize(2);fixed[0]", false),
                Ok(Completion::Value(_))
            ));
            assert!(matches!(
                engine.interp.fast_get_elem(fixed, 0.0),
                Some(Value::Undefined)
            ));
        }
    }

    fn exercise(source: &str) {
        for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(0);
            match engine.eval(source, false).expect("parse") {
                Completion::Value(v) => assert_eq!(v, "ok", "{tier:?}"),
                Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
            }
        }
    }

    #[test]
    fn numeric_view_aliases_and_assignment_results() {
        exercise(
            r#"
            var view;
            function load(a,k) { return a[k] }
            function store(a,k,x) { return a[k] = x }
            function captured(k,x) { return view[k] = x }
            function write(k,x) { view[k] = x }
            function read(k) { return view[k] }
            function overwrite(a,k,x) { a[k] = x }
            function test(C, expected) {
                var b = new ArrayBuffer(64), a = new C(b, 8, 3), alias = new C(b, 8);
                view = a;
                for (var j=0; j<64; j++) {
                    var k=j%3, x=4294967295;
                    overwrite(a,k,1);
                    if (read(k)!==1 || store(a,k,x)!==x || alias[k]!==expected) throw "local";
                    write(k,2);
                    if (load(a,k)!==2 || captured(k,x)!==x || read(k)!==expected) throw "captured";
                }
                if (store(a,-0,-0)!==0 || a[0]!==0) throw "negative zero";
                for (var key of [NaN, Infinity, -1, 0.5, 3, 4294967296, "-0"]) {
                    if (store(a,key,7)!==7 || load(a,key)!==undefined) throw "bounds";
                }
            }
            test(Int8Array,-1); test(Uint8Array,255);
            test(Int16Array,-1); test(Uint16Array,65535);
            test(Int32Array,-1); test(Uint32Array,4294967295);
            test(Float32Array,4294967296); test(Float64Array,4294967295);
            var a = new Uint32Array(1);
            for (var x of [1.5, -1.5, Infinity, NaN, 2**63+2048, -(2**63), 1e30]) {
                if (!Object.is(store(a,0,x), x) || load(a,0)!==(x>>>0)) throw "modulo";
            }
            var f = new Float64Array(1);
            if (!Object.is(store(f,0,-0),-0) || !Object.is(load(f,0),-0)) throw "sign";
            view = {get 0(){return 19},set 0(v){this.value=v}};
            if (captured(0,5)!==5 || read(0)!==19 || view.value!==5) throw "accessor";
            "ok"
        "#,
        );
    }

    #[test]
    fn view_guards_recheck_buffers_and_observable_conversions() {
        exercise(
            r#"
            function put(a,k,v) { a[k]=v }
            function get(a,k) { return a[k] }
            var b = new ArrayBuffer(16,{maxByteLength:64});
            var fixed = new Uint16Array(b,4,4), live = new Uint16Array(b,4);
            for (var j=0;j<64;j++) {
                put(fixed,0,j);
                if (get(live,0)!==j || get(fixed,0)!==j) throw "alias";
            }
            b.resize(6); put(fixed,0,11);
            if (get(fixed,0)!==undefined || get(live,0)!==63) throw "shrink";
            b.resize(32); put(live,10,12);
            if (get(fixed,0)!==63 || get(live,10)!==12) throw "grow";
            var calls=0;
            put(fixed,0,{valueOf(){calls++; b.resize(0); return 5}});
            put(fixed,0,{valueOf(){calls++; b.resize(16); return 7}});
            if (calls!==2 || get(fixed,0)!==7) throw "coercion";
            var next=b.transfer(); put(fixed,0,19);
            if (get(live,0)!==undefined || new Uint16Array(next)[2]!==7) throw "transfer";
            var a=new Uint8Array(next);
            put(a,0,48); get(a,0); $262.detachArrayBuffer(next); put(a,0,2);
            if (get(a,0)!==undefined) throw "detach";
            var frozen=new Uint8Array(new ArrayBuffer(2).transferToImmutable());
            function strictPut(a) { "use strict"; a[0]=6 }
            put(frozen,0,5);
            if(get(frozen,0)!==0) throw "immutable";
            try { strictPut(frozen); throw "missing error" } catch(e) { if (!(e instanceof TypeError)) throw e }
            var effects=0, proxy=new Proxy(new Uint8Array(2),{
                get(t,k){effects++;return t[k]},set(t,k,v){effects++;t[k]=v;return true}
            });
            put(proxy,0,33);
            if (get(proxy,0)!==33 || effects!==2) throw "proxy";
            var shared=new Uint32Array(new SharedArrayBuffer(8));
            put(shared,0,42);
            if (Atomics.load(shared,0)!==42) throw "shared";
            var big = new BigInt64Array(1); put(big,0,7n);
            try { put(big,0,1); throw "missing error" } catch(e) { if (!(e instanceof TypeError)) throw e }
            var c=new Uint8ClampedArray(2); put(c,0,2.5); put(c,1,3.5);
            if (get(c,0)!==2 || get(c,1)!==4 || get(big,0)!==7n) throw "fallback";
            "ok"
        "#,
        );
    }
}
