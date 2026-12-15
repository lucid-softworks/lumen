use lumen::{bytecode::Tier, Completion, Engine};

fn check(script: &str) {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(script, false).unwrap() {
            Completion::Value(v) => assert_eq!(v, "ok", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}

#[test]
fn numeric_view_stores_preserve_conversion_bounds_and_aliases() {
    check(
        r#"
        function put(a,k,v) { return a[k]=v }
        function assert(x) { if (!x) throw Error('store') }
        let b=new ArrayBuffer(8,{maxByteLength:32});
        let a=new Uint8Array(b,2), fixed=new Uint8Array(b,2,6), alias=new Uint8Array(b);
        for(let k=0;k<200;k++) assert(put(a,k%6,k+256)===k+256 && alias[k%6+2]===k);
        put(fixed,-0,513); assert(alias[2]===1);
        b.resize(4); put(fixed,0,4); assert(alias[2]===1);
        let calls=0, value={valueOf(){ calls++; b.resize(12); return 259 }};
        assert(put(a,7,value)===value && a[7]===3 && calls===1);
        put(a,1.5,value); assert(calls===2 && a[1.5]===undefined);
        let caught=0;
        try { put(new BigInt64Array(1),0,2) } catch(e) { caught+=e instanceof TypeError }
        try { put(a,50,1n) } catch(e) { caught+=e instanceof TypeError }
        assert(caught===2);
        let wide=new Uint32Array(1);
        for (let x of [1e20,-1e20,2**63,1e40,Infinity,NaN]) {
            put(wide,0,x); assert(wide[0]===(x>>>0));
        }
        let clamped=new Uint8ClampedArray(2);
        put(clamped,0,2.5);put(clamped,1,3.5);assert(clamped.join()==='2,4');
        $262.detachArrayBuffer(b); put(a,0,7); assert(a[0]===undefined);
        'ok'
    "#,
    );
}

#[test]
fn splice_rechecks_descriptors_after_user_code() {
    check(
        r#"
        function assert(x) { if (!x) throw Error('splice') }
        function edit(a,v) { return a.splice(1,1,v,a) }
        function literal(){ return [1,2,3] }
        let obj={}, a=literal(), r=edit(a,obj);
        assert(r[0]===2 && a[1]===obj && a[2]===a && a[3]===3 && literal().join()==='1,2,3');
        a=[];
        for(let k=0;k<160;k++) a.push(k);
        for(let k=0;k<80;k++) {
            assert(edit(a,obj)[0]===(k ? obj : 1));
            assert(a.splice(2,1)[0]===a && a.length===160 && a[159]===159);
        }
        assert(Object.keys(a).length===160 && Object.getOwnPropertyDescriptor(a,2).value===2);
        a=literal();
        a.constructor={get [Symbol.species](){ Object.defineProperty(a,2,{writable:false}); return Array }};
        let caught=false; try { edit(a,7) } catch(e) { caught=e instanceof TypeError }
        assert(caught && a.join()==='1,7,3,3');
        a=literal();
        Object.defineProperty(a,1,{get(){a.length=2;return 9},configurable:true});
        assert(a.splice(0,2).join()==='1,9' && a.length===1 && !(0 in a));
        a=literal();
        let seen=0;
        Object.defineProperty(Array.prototype,3,{set(v){seen=v}, configurable:true});
        edit(a,8); delete Array.prototype[3];
        assert(seen===3 && !(3 in a));
        a=Object.preventExtensions(literal());
        caught=false; try { edit(a,4) } catch(e) { caught=e instanceof TypeError }
        assert(caught && a.join()==='1,2,3');
        'ok'
    "#,
    );
}

#[test]
fn single_code_units_keep_full_conversion_and_evaluation_order() {
    check(
        r#"
        let calls=0;
        function make(v) { return String.fromCharCode(v) }
        for(let x of [0,255,65535,65.9,-1.9,1e20,NaN,Infinity,0xd800,0xdc00]) {
            const s=make({valueOf(){calls++;return x}});
            if(s.length!==1 || s.charCodeAt(0)!==(x&65535)) throw Error('unit');
        }
        let caught=false;
        try { make(1n) } catch(e) { caught=e instanceof TypeError }
        if(!caught || calls!==10 || String.fromCharCode(0xd83d,0xde00)!=='😀') throw Error('conversion');
        'ok'
    "#,
    );
}

#[test]
fn decimal_integer_parsing_keeps_exponents_signed_zero_and_coercion_order() {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        let result = engine
            .eval(
                r#"
            let calls=[];
            function check(n,r) {
                if (!Object.is(parseInt(n,r),parseInt(String(n),r))) throw Error(n);
            }
            for (let r of [undefined,0,10,10.5,2,16,36,4294967306,Infinity]) {
                for (let x of [0,-0,-0.5,0.5,-20.999,1e-7,-1e-7,1e-6,-1e-6,
                               1e-5,2**32,2**53-1,2**53,1e20,1e21,NaN,-Infinity]) check(x,r);
            }
            let radix={valueOf(){calls.push("radix");return 10}};
            parseInt({toString(){calls.push("input");return "101"}},radix);
            parseInt(11,radix);
            try {parseInt(2,{valueOf(){calls.push("throw");throw Error()}})}catch(e){}
            [Object.is(parseInt(-0),0),Object.is(parseInt(-0.5),-0),
             parseInt(-1e-7),parseInt("0xA"),calls.join("/")].join(",")
        "#,
                false,
            )
            .unwrap();
        assert!(
            matches!(result, Completion::Value(v) if v=="true,true,-1,10,input/radix/radix/throw")
        );
    }
}
