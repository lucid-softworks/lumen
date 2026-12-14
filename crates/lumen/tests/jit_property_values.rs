//! Warm property sites, then change value kinds and descriptors without changing the source.
use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn cached_property_values_keep_ownership_and_recheck_live_objects() {
    let source = r#"
        function local(o) { return o.p; }
        function receiver() { return this.p; }
        const o={p:1};
        for(let n=0;n<200;n++) { local(o); receiver.call(o); }
        const out=[];
        const sym=Symbol('kept'), ref={marker:'alive'};
        for(const v of [undefined,null,false,true,0,-0,NaN,Infinity,-Infinity,3.5,'text','\ud83d\ude00',sym,ref,12n]) {
            o.p=v;
            const a=local(o), b=receiver.call(o);
            out.push(Object.is(a,v),Object.is(b,v));
            // Another write must not invalidate either returned owner.
            o.p=0;
            out.push(Object.is(a,v),Object.is(b,v));
        }
        let calls=0;
        Object.defineProperty(o,'p',{get(){calls++;return ref;},configurable:true});
        out.push(local(o)===ref,receiver.call(o)===ref,calls);
        delete o.p;
        const proto={p:sym};
        Object.setPrototypeOf(o,proto);
        out.push(local(o)===sym,receiver.call(o)===sym);
        function inherited(o) { return o.p; }
        const mid={}, leaf=Object.create(mid);
        Object.setPrototypeOf(mid,proto);
        for(let n=0;n<200;n++) inherited(leaf);
        out.push(inherited(leaf)===sym);
        proto.p=ref;
        out.push(inherited(leaf)===ref);
        mid.p='shadow';
        out.push(inherited(leaf));
        delete mid.p;
        Object.defineProperty(proto,'p',{get(){return this===leaf?'receiver':'wrong';}});
        out.push(inherited(leaf));
        delete proto.p;
        out.push(inherited(leaf));
        out.push(local(new Proxy({p:8},{get(t,k){return k==='p'?9:t[k];}})));
        out.join('|')
    "#;
    let mut expected = None;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(8);
        match engine.eval(source, false).unwrap() {
            Completion::Value(v) => match &expected {
                None => expected = Some(v),
                Some(expected) => assert_eq!(&v, expected, "{tier:?}"),
            },
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}

#[test]
fn computed_reads_preserve_live_keys_receivers_and_coercion_order() {
    let source = r#"
        function local(o, k) { return o[k]; }
        function nested(box, k) { return box.value[k]; }
        function invoke(o, k) { return o[k](); }
        const proto = { left: 1, right: 2, read() { return this.id; } };
        const node = Object.create(proto), box = {value: node};
        node.id = 7;
        for (let i = 0; i < 400; i++) {
            const key = (i & 1 ? 'left!' : 'right!').slice(0, -1);
            const expected = i & 1 ? 1 : 2;
            if (local(node, key) !== expected || nested(box, key) !== expected ||
                invoke(node, 'read') !== 7 || local(node, 'missing') !== undefined)
                throw new Error('computed key or receiver');
        }
        let hits = 0;
        Object.defineProperty(proto, 'left', {get() {
            hits++;
            this.right = 8;
            return this.id;
        }});
        if (nested(box, 'left') !== 7 || local(node, 'right') !== 8 || hits !== 1)
            throw new Error('getter');
        const proxy = new Proxy({}, {get(t, k, r) { hits++; return r === node && k === 'x'; }});
        Object.setPrototypeOf(node, proxy);
        if (!local(node, 'x') || hits !== 2) throw new Error('proxy');
        const marker = {id: 42};
        const throwing = {get field() { throw marker; }};
        box.value = throwing;
        for (const read of [() => nested(box, 'field'), () => local(throwing, 'field')]) {
            try { read(); throw new Error('missing getter throw'); }
            catch (e) { if (e !== marker || e.id !== 42) throw e; }
        }
        const sym = Symbol();
        node[sym] = 9;
        const key = {[Symbol.toPrimitive]() { hits++; return sym; }};
        if (local(node, key) !== 9 || hits !== 3) throw new Error('symbol');
        try { local(null, key); throw new Error('missing throw'); }
        catch (e) { if (!(e instanceof TypeError) || hits !== 3) throw e; }
        if (local(['a'], '0') !== 'a' || local(new String('abc'), 'length') !== 3 ||
            local(new Uint8Array([4]), '0') !== 4) throw new Error('exotic');
        true
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(8);
        if let Completion::Throw { name, message } = engine.eval(source, false).unwrap() {
            panic!("{tier:?}: {name}: {message}");
        }
    }
}

#[test]
fn array_prototype_methods_recheck_keys_when_indexed_slots_move() {
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    engine.set_tier_threshold(0);
    let result = engine
        .eval(
            r#"
        function check(name, similar) {
            const call = Function("o", "return o." + name + "()");
            const a=[], b=[];
            function wrong(){throw 'wrong key'}
            function right(){return this.token}
            a[0]=1;
            a[name]=right; a[similar]=wrong;
            b[name]=right; b[similar]=wrong;
            const x=Object.create(a), y=Object.create(b);
            x.token=41; y.token=42;
            for(let i=0;i<500;i++) if(call(x)!==41) throw 'warm';
            if(call(y)!==42) throw 'different slots';
            delete a[0];
            if(call(x)!==41) throw 'shift';
            let reads=0;
            Object.defineProperty(a,name,{get(){reads++;return right}});
            if(call(x)!==41 || reads!==1) throw 'getter';
            Object.setPrototypeOf(x,b);
            b[name]=function(){return 99};
            if(call(x)!==99) throw 'new method';
        }
        for(const n of [1,2,3,4,5,6,7,8,9]) check('a'.repeat(n),'a'.repeat(n-1)+'b');
        check('ééé','ééè');
        'passed'
    "#,
            false,
        )
        .unwrap();
    assert!(matches!(result, Completion::Value(v) if v=="passed"));
}

#[test]
fn inherited_reads_recheck_deep_shadowing_accessors_and_missing_keys() {
    let source = r#"
        function read(o) { return o.x; }
        function missing(o) { return o.missing; }
        function check(ok) { if (!ok) throw new Error('stale deep cache'); }
        for (let depth = 4; depth <= 10; depth++) {
            const root = Object.create(null), levels = [root];
            root.x = 7;
            for (let i = 0; i < depth; i++) levels.push(Object.create(levels[i]));
            const leaf = levels[depth];
            for (let i = 0; i < 200; ++i) check(read(leaf) === 7 && missing(leaf) === undefined);
            root.x = leaf;
            check(read(leaf) === leaf);
            levels[2].x = 12;
            check(read(leaf) === 12);
            delete levels[2].x;
            let gets = 0;
            Object.defineProperty(root, 'x', {get(){ gets++; return this; }, configurable:true});
            check(read(leaf) === leaf && gets === 1);
            Object.setPrototypeOf(root, {missing:19});
            check(missing(leaf) === 19);
            Object.setPrototypeOf(levels[2], new Proxy({}, {
                get(t,k,r) { return r === leaf && k === 'x' ? 37 : 0; }
            }));
            check(read(leaf) === 37);
        }
        'passed'
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(source, false).unwrap() {
            Completion::Value(v) => assert_eq!(v, "passed", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}
