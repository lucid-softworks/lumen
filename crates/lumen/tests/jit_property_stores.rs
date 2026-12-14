use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn shared_stores_transfer_owners_and_recheck_descriptors() {
    let program = r#"
        function store(o, v) { o.x = v; }
        function method(v) { this.x = v; }
        function copy(o, src) { o.x = src.x; }
        function computed(holder, v) { holder.child.x = v; }
        function add(holder, v) { holder.child.x += v; }
        const o = {x: 0, method}, holder = {child:o}, src = {x:null};
        const sym = Symbol('key');
        const values = ['abc', sym, {}, null, false, true, 3.5, -0, NaN, undefined, 7n];
        for (let i = 0; i < 1200; ++i) {
            const v = values[i % values.length];
            store(o, v);
            if (!Object.is(o.x, v)) throw 'local';
            src.x = v;
            o.method('temporary-' + i);
            copy(o, src);
            if (!Object.is(o.x, v)) throw 'copy';
            computed(holder, sym);
            if (o.x !== sym) throw 'stack';
            o.method(v);
            if (!Object.is(o.x, v)) throw 'this';
            store(o, i);
            add(holder, 2);
            if (o.x !== i + 2) throw 'append';
        }
        src.x = 'lasting' + (o.x + 1);
        copy(o, src);
        src.x = sym;
        if (o.x !== 'lasting1202') throw 'borrow';
        copy(o, o);
        if (o.x !== 'lasting1202') throw 'self copy';
        computed(holder, o);
        computed(holder, 'after cycle');
        if (o.x !== 'after cycle') throw 'self reference';
        let log = '';
        Object.defineProperty(o, 'x', {
            configurable: true, get() { log += 'g'; return 2; },
            set(v) { log += String(v); if (v === 7) throw 9; }
        });
        store(o, 'a'); o.method('b'); computed(holder, 'c'); add(holder, 3);
        try { store(o, 7); } catch (e) { log += e; }
        if (log !== 'abcg579') throw log;
        Object.defineProperty(o, 'x', {value:sym,writable:false});
        store(o, 'blocked'); copy(o, {x:'blocked'});
        if (o.x !== sym) throw 'descriptor';
        'passed'
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        for threshold in [0, 8] {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(threshold);
            match engine.eval(program, false).unwrap() {
                Completion::Value(v) => assert_eq!(v, "passed", "{tier:?}"),
                Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
            }
        }
    }
}

#[test]
fn cached_creation_observes_inherited_writes_and_extensibility() {
    let program = r#"
        function set(o, v) { 'use strict'; o.x = v; }
        function method(v) { 'use strict'; this.x = v; }
        const proto = {method}, other = {method};
        let calls = 0;
        function fresh(p) { const o = Object.create(p); o.a = 1; return o; }
        for (let i=0; i<1000; ++i) {
            const a = fresh(proto), b = fresh(proto);
            set(a, i); b.method(i);
            if (a.x!==i || b.x!==i) throw 'warm';
        }
        const sealed = Object.preventExtensions(fresh(proto));
        let errors = 0;
        try { set(sealed, 1); } catch (e) { if (e instanceof TypeError) ++errors; }
        try { sealed.method(1); } catch (e) { if (e instanceof TypeError) ++errors; }
        Object.defineProperty(other, 'x', {set(v) { calls += v; }});
        set(fresh(other), 1); fresh(other).method(2);
        Object.defineProperty(proto, 'x', {
            configurable:true, set(v) { calls += v; this.received = v; }
        });
        const a = fresh(proto), b = fresh(proto);
        set(a, 4); b.method(8);
        if (calls!==15 || a.received!==4 || b.received!==8) throw 'setter';
        Object.defineProperty(proto, 'x', {value:17,writable:false});
        try { set(fresh(proto), 1); } catch (e) { if (e instanceof TypeError) ++errors; }
        try { fresh(proto).method(1); } catch (e) { if (e instanceof TypeError) ++errors; }
        if (errors!==4 || sealed.x!==17) throw 'descriptor';
        'passed'
    "#;
    for tier in [Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(program, false).unwrap() {
            Completion::Value(v) => assert_eq!(v, "passed", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}
