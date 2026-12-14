//! Shared activation layouts preserve closure identity, hoisting and initialization.
use lumen::{bytecode::Tier, Completion, Engine};

fn check(source: &str) {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut e = Engine::new();
        e.set_tier(tier);
        e.set_tier_threshold(0);
        let script = format!(
            "function assert(x) {{ if(!x) throw new Error('assertion'); }}\nfunction runChecks() {{ {source} }} runChecks();\n'passed'"
        );
        match e.eval(&script, false).unwrap() {
            Completion::Value(v) => assert_eq!(v, "passed", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}

#[test]
fn large_activations_are_independent_and_updates_are_live() {
    check(
        r#"
        function make(seed) {
            let a=seed,b=2,c=3,d=4,e=5,f=6,g=7,h=8,i=9,j=10;
            return {read:()=>a+b+c+d+e+f+g+h+i+j,write:(v)=>{a=v;}};
        }
        for(let i=0;i<300;i++) {
            const a=make(1),b=make(11);
            assert(a.read()===55 && b.read()===65);
            a.write(20);
            assert(a.read()===74 && b.read()===65);
        }
    "#,
    );
}

#[test]
fn hoisted_collisions_tdz_const_and_owned_values() {
    check(
        r#"
        function make(arg) { var arg; function arg() { return 9; } return ()=>arg; }
        function tdz() {
            const read=()=>later;
            let threw=false;
            try { read(); } catch(e) { threw=e instanceof ReferenceError; }
            const later={value:7};
            return [threw,read,()=>{try {later=1;}catch(e){return e instanceof TypeError;}}];
        }
        function big(v) { let x=v; const read=()=>x; x=x+1n; return read(); }
        for(let i=0;i<300;i++) {
            assert(make(3)()()===9);
            const result=tdz();
            assert(result[0] && result[1]().value===7 && result[2]());
            assert(big(9007199254740992n)===9007199254740993n);
        }
    "#,
    );
}

#[test]
fn captured_slots_keep_ownership_across_recursion_and_reassignment() {
    check(
        r#"
        function recurse(n, seed) {
            let x = seed;
            const read = () => x;
            if (n) {
                const inner = recurse(n - 1, {n});
                assert(x === seed && inner() !== x);
            }
            x = {seed};
            x = read().seed;
            assert(x === seed);
            x = 123456789012345678901234567890n;
            assert(read() === x);
            x = Symbol("fresh");
            assert(read() === x);
            x = "value" + n;
            assert(read() === x);
            x = seed;
            return read;
        }
        for (let i = 0; i < 250; i++) {
            const o = {i};
            const inspect = recurse(3, o);
            if (i % 50 === 0) $262.gc();
            assert(inspect() === o);
        }
        "#,
    );
}

#[test]
fn captured_for_vars_share_one_binding_across_iterations_and_labels() {
    check(
        r#"
        function collect(seed) {
            var i = seed;
            const first = () => i;
            const reads = [];
            for (var i, j = i + 2; i < j; i++) {
                reads.push(() => [i, j]);
            }
            for (var i = j + 1; i < j + 2; ++i) {}
            return [first, reads];
        }
        function search(n) {
            const read = () => i;
            try {
                for (var i = 0; i < n; i++) {
                    a: b: {
                        skip: if (i === 0) break skip;
                        if (i === 0) continue;
                        if (i === 1) break a;
                        if (i === 2) break;
                        throw 100;
                    }
                }
                throw read();
            } catch (value) { return value; }
        }
        for (let k = 0; k < 150; k++) {
            const [read, entries] = collect(k);
            assert(read() === k + 4 && entries.length === 2);
            assert(entries[0]()[0] === k + 4 && entries[1]()[1] === k + 2);
            assert(search(10) === 2);
            for (var named = function() {};;) { assert(named.name === "named"); break; }
        }
        "#,
    );
}

#[test]
fn labelled_break_closes_iterator_and_preserves_outer_handler() {
    check(
        r#"
        function run() {
            let closed = 0;
            const iter = {
                [Symbol.iterator]() { return this; },
                next() { return {done:false, value:42}; },
                return() { closed++; return {}; }
            };
            try {
                done: {
                    for (const item of iter) {
                        try { if (item === 42) break done; }
                        catch (e) { return -1; }
                        return -2;
                    }
                    return -3;
                }
                throw 7;
            } catch (e) { return closed + e; }
        }
        for (let i = 0; i < 100; ++i) assert(run() === 8);
        "#,
    );
}

#[test]
fn deferred_closure_cleanup_preserves_escaped_callbacks_and_accessors() {
    check(
        r#"
        let getterCalls = 0;
        function make(n) {
            const box = { get value() { getterCalls++; return local(); } };
            function local() { return n; }
            function next() { return ++n; }
            function read() { return [box.value, next()]; }
            return {read};
        }
        const first = make(42);
        const last = make(100);
        for (let k=0; k<1000; k++) make(k);
        assert(getterCalls === 0);
        assert(first.read().join() === '42,43');
        $262.gc();
        assert(last.read().join() === '100,101');
        assert(first.read().join() === '43,44');
        assert(getterCalls === 3);
        "#,
    );
}

#[test]
fn bound_and_constructed_closures_keep_their_original_environment() {
    check(
        r#"
        function factory(seed) {
            function Counter(delta) {
                seed += delta;
                if (this instanceof Counter) this.value = seed;
                else return seed;
            }
            return [Counter.bind(null, 2), () => seed, Counter];
        }
        const a = factory(3), b = factory(90);
        for (let k = 0; k < 300; k++) {
            const [increment, read, C] = k % 2 ? a : b;
            const before = read();
            assert(increment() === before + 2);
            const value = new increment();
            assert(value instanceof C && value.value === before + 4);
            assert(read() === before + 4);
            if (k % 43 === 0) $262.gc();
        }
        assert(a[1]() === 603 && b[1]() === 690);
        "#,
    );
}
