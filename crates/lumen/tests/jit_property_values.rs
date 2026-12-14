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
