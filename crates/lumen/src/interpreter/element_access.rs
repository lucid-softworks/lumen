//! Checked numeric element access for side-table-backed TypedArrays.

use super::Interp;
use crate::value::{Gc, TaInfo, Value};
use std::rc::Rc;

impl Interp {
    #[cfg(target_arch = "x86_64")]
    pub(crate) fn remember_view(&mut self, object: &Gc) {
        let receiver = Rc::as_ptr(object) as usize;
        let Some(&info) = self.typed_arrays.get(&receiver) else {
            return;
        };
        self.cache_view(receiver, &info);
    }

    /// Read a numeric TypedArray key without materializing its property-key string.
    ///
    /// Returning `Some(undefined)` for a non-index numeric key is intentional: canonical
    /// numeric keys that are not valid integer indices are handled by TypedArray's integer-
    /// indexed exotic object and must not fall through to ordinary properties or prototypes.
    #[inline]
    pub(crate) fn fast_typed_array_get(&self, object: &Gc, key: f64) -> Option<Value> {
        let info = self
            .typed_arrays
            .get(&(Rc::as_ptr(object) as usize))
            .copied()?;
        let index = numeric_index(key).unwrap_or(usize::MAX);
        if info.kind.is_bigint() || self.shared_buffers.contains_key(&info.buffer) {
            return Some(self.ta_read(&info, index));
        }
        let value = self
            .array_buffers
            .get(&info.buffer)
            .and_then(|buf| {
                element_range(&info, index, buf.len()).map(|range| info.kind.read(&buf[range]))
            })
            .map_or(Value::Undefined, Value::Num);
        Some(value)
    }

    /// Only Number-to-Number stores need no observable conversion. Immutable buffers, other values and
    /// BigInt views must use IntegerIndexedElementSet even for invalid indices.
    #[inline]
    pub(crate) fn fast_typed_array_set(&mut self, object: &Gc, key: f64, value: f64) -> bool {
        let Some(info) = self.typed_arrays.get(&(Rc::as_ptr(object) as usize)) else {
            return false;
        };
        if info.kind.is_bigint() || self.immutable_buffers.contains(&info.buffer) {
            return false;
        }
        let Some(index) = numeric_index(key) else {
            return true;
        };
        if self.shared_buffers.contains_key(&info.buffer) {
            let info = *info;
            self.ta_write(&info, index, value);
        } else {
            self.array_buffers.overwrite(info, index, value);
        }
        true
    }
}

// Derive bounds from the same live buffer borrow used for the access. A fixed
// view must fit in its entirety, even when only its first element is requested.
#[inline]
pub(super) fn element_range(
    info: &TaInfo,
    index: usize,
    bytes: usize,
) -> Option<std::ops::Range<usize>> {
    let width = info.kind.elsize();
    let available = bytes.checked_sub(info.offset)? / width;
    if index >= available || (!info.track && (info.len > available || index >= info.len)) {
        return None;
    }
    let start = info.offset + index * width;
    Some(start..start + width)
}

#[inline]
fn numeric_index(key: f64) -> Option<usize> {
    let index = key as usize;
    (index as f64 == key && index != usize::MAX).then_some(index)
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

    #[test]
    fn typed_stores_guard_receiver_conversion_and_live_bounds() {
        let source = r#"
            function put(a, i, v) { return a[i] = v; }
            function get(a, i) { return a[i]; }
            function check(ok) { if (!ok) throw Error("unexpected indexed access"); }
            var b = new ArrayBuffer(8, {maxByteLength: 16});
            var fixed = new Uint16Array(b, 2, 3), tracking = new Uint16Array(b, 2);
            for (var i = 0; i < 100; ++i) put(fixed, i % 3, i);
            check(put(fixed, -0, 65539) === 65539 && get(tracking, 0) === 3);
            b.resize(4);
            put(fixed, 0, 7);
            check(get(fixed, 0) === undefined && get(tracking, 0) === 3);
            var calls = 0;
            var v = {valueOf() { ++calls; b.resize(12); return 9; }};
            check(put(fixed, 2, v) === v && get(tracking, 2) === 9 && calls === 1);
            put(tracking, 4, 42);
            put(fixed, 4, 8);
            check(get(tracking, 4) === 42);
            for (var key of [-1, 0.5, NaN, Infinity, -Infinity, 2 ** 64, "-0"]) {
                put(fixed, key, 5);
                check(get(fixed, key) === undefined);
            }
            var big = new BigInt64Array(1), threw = 0;
            try { put(big, 2, 1); } catch(e) { if (e instanceof TypeError) ++threw; }
            check(threw === 1 && put(big, 0, 7n) === 7n && get(big, 0) === 7n);
            var plain = {set 0(x) { calls += x; }};
            put(plain, 0, 2);
            var proxy = new Proxy(fixed, {set(t,k,x) { calls += x; return true; }});
            put(proxy, 0, 3);
            check(calls === 6 && get(fixed, 0) === 3);
            $262.detachArrayBuffer(b);
            put(tracking, 0, 9);
            check(get(tracking, 0) === undefined);
            try { put(tracking, 0, {valueOf() { throw 17; }}); } catch(e) { calls += e; }
            check(calls === 23);
            var ints = new Uint32Array(1);
            put(ints, 0, 2 ** 63 + 2048);
            check(get(ints, 0) === 2048);
            put(ints, 0, -(2 ** 63) - 2048);
            check(get(ints, 0) === 4294965248);
            var frozen = new Uint8Array(new ArrayBuffer(4).transferToImmutable());
            check(put(frozen, 0, 9) === 9 && get(frozen, 0) === 0);
            function strictPut(a, i, v) { "use strict"; a[i] = v; }
            try { strictPut(frozen, 0, 3); } catch(e) { if (e instanceof TypeError) ++threw; }
            check(threw === 2 && get(frozen, 0) === 0);
            var shared = new Uint8ClampedArray(new SharedArrayBuffer(2));
            put(shared, 1, 3.5);
            check(get(shared, 1) === 4);
            true
        "#;
        for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(0);
            match engine.eval(source, false).unwrap() {
                Completion::Value(v) => assert_eq!(v, "true", "{tier:?}"),
                Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
            }
        }
    }

    #[test]
    fn typed_stack_receivers_survive_rebinding_and_guard_misses() {
        let source = r#"
            var view = new Int8Array(2);
            function store(x) { view[0] = x; return view[1] = x; }
            function load() { return view[0] + view[1]; }
            function check(ok) { if (!ok) throw Error("stack receiver"); }
            for (var n = 0; n < 100; ++n) {
                check(store(256 + n) === 256 + n && load() === 2 * n);
            }
            var old = view, calls = 0;
            var value = { valueOf() { ++calls; view = [7, 8]; return 12; } };
            check(store(value) === value && old[0] === 12 && old[1] === 99);
            check(calls === 1 && view[1] === value);
            view = {0: 13, get 1() { ++calls; return 4; }};
            check(load() === 17 && calls === 2);
            view = new Proxy(old, {set() { throw 27; }});
            try { store(6); } catch (e) { calls += e; }
            view = old;
            check(calls === 29 && store(-0) === 0 && load() === 0);
            true
        "#;
        for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(0);
            match engine.eval(source, false).unwrap() {
                Completion::Value(v) => assert_eq!(v, "true", "{tier:?}"),
                Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
            }
        }
    }

    #[test]
    fn typed_view_cache_rechecks_aliases_and_live_storage() {
        let script = r#"
            function check(x) { if (!x) throw Error("stale view"); }
            var b = new ArrayBuffer(32, {maxByteLength: 4096});
            var view = new Int32Array(b, 4, 4);
            var fixed = view, tracking = new Uint8Array(b, 4);
            function put(k, v) { return view[k] = v; }
            function get(k) { return view[k]; }
            function poke(k, v) { tracking[k] = v; }
            for (var i=0; i<128; ++i) {
                check(put(i & 3, i) === i && get(i & 3) === i);
                poke(0, i);
                check(get(0) === i);
            }
            check(Object.is(put(-0, -0), -0) && get(0) === 0);
            check(put(0, 2 ** 63 + 2048) === 2 ** 63 + 2048 && get(0) === 2048);
            put(0, Infinity); check(get(0) === 0);
            put(0, 123);
            b.resize(12);
            check(get(0) === undefined && tracking[0] === 123);
            put(0, 99); check(tracking[0] === 123);
            b.resize(4096);
            check(get(0) === 123 && get(3) === 0);
            poke(4091, 53); check(tracking[4091] === 53);
            var copy = b.transfer();
            put(0, 7); poke(0, 9);
            check(get(0) === undefined && new Uint8Array(copy)[4] === 123);
            var views = [];
            for (var i=0; i<130; ++i) views.push(new Int16Array(2));
            for (var i=0; i<130; ++i) { view = views[i]; put(1, i); }
            for (var i=0; i<130; ++i) { view = views[i]; check(get(1) === i); }
            view = new Float32Array(4);
            check(put(0, 1.1) === 1.1 && get(0) === Math.fround(1.1));
            check(Object.is(put(2, -0), -0) && Object.is(get(2), -0));
            check(Number.isNaN(put(3, NaN)) && Number.isNaN(get(3)));
            view = new Uint8ClampedArray(1);
            put(0, 2.5); check(get(0) === 2);
            put(0, 3.5); check(get(0) === 4);
            view = new BigInt64Array(1);
            put(0, 23n); check(get(0) === 23n);
            view = {set 0(x) { throw x; }};
            var caught = false;
            try { put(0, 123); } catch(e) { caught = e === 123; }
            check(caught);
            true
        "#;
        for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(0);
            match engine.eval(script, false).unwrap() {
                Completion::Value(v) => assert_eq!(v, "true", "{tier:?}"),
                Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
            }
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
    fn sparse_reads_and_searches_recheck_prototypes_and_far_entries() {
        exercise(
            r#"
            function read(a, k) { return a[k]; }
            const a = [0, , 2];
            for (let n = 0; n < 100; n++) {
                if (read(a, 1) !== undefined || read(a, 5) !== undefined) throw 1;
            }
            if (!a.includes(undefined) || a.indexOf(undefined) !== -1) throw 2;
            if (a.findIndex(v => v === undefined) !== 1) throw 3;
            Array.prototype[1] = 7;
            Object.prototype[5] = 8;
            if (read(a, 1) !== 7 || read(a, 5) !== 8 || !a.includes(7)) throw 4;
            delete Array.prototype[1];
            delete Object.prototype[5];
            if (read(a, 1) !== undefined || read(a, 5) !== undefined) throw 5;
            a[100000] = 42;
            if (read(a, 100000) !== 42 || !a.includes(42, 99999)) throw 6;
            let calls = 0;
            Object.defineProperty(a, 100000, {get() { calls++; return this === a ? 9 : 0; }});
            if (read(a, 100000) !== 9 || !a.includes(9, 100000) || calls !== 2) throw 7;
            Object.setPrototypeOf(a, {get 1() { return this[2]; }});
            if (read(a, 1) !== 2) throw 8;
            'ok'
        "#,
        );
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
