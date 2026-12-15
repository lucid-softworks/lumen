use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn numeric_element_stores_keep_properties_and_mirrors_coherent() {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        let result = engine.eval(r#"
            function assert(v) { if (!v) throw new Error('numeric store'); }
            function put(a,k,v) { return a[k]=v; }
            function drop(a,k,v) { a[k]=v; }
            function read(a,k) { return a[k]; }
            const a=new Array(80);
            for(let j=0;j<a.length;j++) a[j]=j;
            for(let j=0;j<500;j++) {
                const k=j%80, v=j/3;
                assert(put(a,k,v)===v);
                assert(Object.getOwnPropertyDescriptor(a,String(k)).value===v);
                assert(read(a,k)===v);
                drop(a,k,-v);
                assert(Object.getOwnPropertyDescriptor(a,String(k)).value===-v);
                assert(read(a,k)===-v);
            }
            for(const v of [-0,Infinity,-Infinity,NaN,2**50]) {
                assert(Object.is(put(a,-0,v),v));
                assert(Object.is(read(a,0),v));
                assert(Object.is(Object.getOwnPropertyDescriptor(a,'0').value,v));
            }
            const object={answer:42}; assert(put(a,0,object)===object && a[0]===object);
            assert(put(a,0,3)===3);
            Object.defineProperty(a,'1',{writable:false});
            const old=a[1]; put(a,1,99); assert(a[1]===old);
            let caught=false; try { (function(a){'use strict';a[1]=42;})(a); }
            catch(e) { caught=e instanceof TypeError; } assert(caught);
            let seen=0; Object.defineProperty(a,'2',{set(v){seen=v;},configurable:true});
            assert(put(a,2,19)===19 && seen===19);
            delete a[3]; Object.defineProperty(Array.prototype,'3',{set(v){seen=v;},configurable:true});
            put(a,3,77); assert(seen===77 && !Object.hasOwn(a,'3')); delete Array.prototype[3];
            a.length=0; put(a,0,8); assert(a.length===1 && a[0]===8);
            for(const k of [-1,0.5,NaN,Infinity,4294967295,4294967296,'x']) {
                put(a,k,91); assert(a[k]===91);
            }
            const target={}; const proxy=new Proxy(target,{set(t,k,v){t[k]=v+1;return true;}});
            put(proxy,0,2); assert(target[0]===3);
            const ta=new Uint8Array(2); put(ta,0,258); assert(ta[0]===2);
            const packed=[1,2,3]; put(packed,1,9); assert(packed[1]===9);
            const frozen=Object.freeze([1,2]); put(frozen,0,8); assert(frozen[0]===1);
            'passed'
        "#, false).unwrap();
        match result {
            Completion::Value(v) => assert_eq!(v, "passed", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}

#[test]
fn grouped_arithmetic_rechecks_descriptors_and_coercions() {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        let result = engine
            .eval(
                r#"
            function check(ok) { if (!ok) throw Error("field group"); }
            function update(o, n) { 'use strict'; o.out = (o.x + o.y) * n; }
            function shift() { this.y = (this.x >>> this.y) + this.z; }
            const a = {x:4,y:2}, b = {x:8,y:2,z:1,out:0};
            for(let i=0;i<500;i++) {
                update(b,i); check(b.out===10*i);
                shift.call(b); check(b.y===3); b.y=2;
                update(a,i); check(a.out===6*i);
            }
            update(b,NaN); check(Number.isNaN(b.out));
            update(b,-0); check(Object.is(b.out,-0));
            let events="";
            b.y={valueOf(){ events+="c"; Object.defineProperty(b,'out',{
                configurable:true, set(v){events+="s"+v}
            });return 4}};
            update(b,3); check(events==="cs36");
            Object.defineProperty(b,'y',{get(){events+="g";return 5}});
            update(b,2); check(events==="cs36gs26");
            Object.defineProperty(a,'out',{writable:false});
            let threw=false; try {update(a,4)} catch(e) {threw=e instanceof TypeError}
            check(threw && a.out===2994);
            const p = new Proxy({x:1,y:2}, {
                get(o,k){events+=k;return o[k]},
                set(o,k,v){events+=k+v;return true}
            });
            update(p,3); check(events==="cs36gs26xyout9");
            "passed"
        "#,
                false,
            )
            .unwrap();
        assert!(
            matches!(result, Completion::Value(ref v) if v=="passed"),
            "{tier:?}"
        );
    }
}

#[test]
fn field_updates_respect_alternate_slots_and_descriptor_changes() {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(32);
        let result = engine
            .eval(
                r#"
            function check(ok) { if (!ok) throw Error("polymorphic update"); }
            function combine(o) { o.sum += o.x + (o.y >>> o.shift); }
            function set(o) { o.sum = (o.x + o.y) * 2; }
            function compare(o) { if(o.x === o.y) return 1; return 2; }
            const a={sum:0,x:7,y:4,shift:1}, b={sum:0,x:8,y:8,shift:2,z:4};
            const c={shift:2,x:3,sum:1,y:8};
            for(let i=0;i<2000;i++) {
                let o=i%2 ? a : b;
                set(o); combine(o);
                check(o.sum === (i%2 ? 31 : 42) && compare(o)===(i%2 ? 2 : 1));
            }
            set(c); combine(c);
            check(c.sum===27 && c.x===3 && c.shift===2 && c.y===8);
            let effects=0;
            Object.defineProperty(a,"x",{get(){effects++;return 5}});
            combine(a); check(effects===1 && a.sum===38);
            Object.defineProperty(b,"sum",{writable:false});
            combine(b); set(b); check(b.sum===42);
            let obj={}; c.x=c.y=obj; check(compare(c)===1);
            c.x={}; check(compare(c)===2);
            "passed"
        "#,
                false,
            )
            .unwrap();
        assert!(
            matches!(result, Completion::Value(ref v) if v=="passed"),
            "{tier:?}"
        );
    }
}

#[test]
fn borrowed_updates_branch_on_the_correct_value_and_retry_before_writes() {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(16);
        let result = engine.eval(r#"
            function check(ok) { if (!ok) throw Error("update"); }
            function inc(o) { if(o.x++ === 0) return "zero"; return "other"; }
            function dec() { if(--this.x <= 0) return "low"; return "high"; }
            function before(o) { return o.x--; }
            function after(o) { return ++o.x; }
            function discard(o) { 'use strict'; o.x++; }
            const obj={x:0,dec};
            for(let i=0;i<900;i++) {
                check(inc(obj)==="zero" && obj.x===1 && obj.dec()==="low" && obj.x===0);
                obj.x=-0; check(Object.is(before(obj),-0) && after(obj)===0);
                discard(obj); check(obj.x===1); obj.x=0;
            }
            obj.x=Infinity; check(obj.dec()==="high" && obj.x===Infinity);
            obj.x=NaN; check(inc(obj)==="other" && Number.isNaN(obj.x));
            obj.x=3n; check(after(obj)===4n && before(obj)===4n && obj.x===3n);
            let events="";
            Object.defineProperty(obj,"x",{get(){events+="g"; return {valueOf(){events+="v";return 0}}},
                                           set(v){events+="s"+v},configurable:true});
            check(inc(obj)==="zero" && events==="gvs1");
            Object.defineProperty(obj,"x",{value:2,writable:false});
            let threw=false; try{ discard(obj) }catch(e){threw=e instanceof TypeError}
            check(threw && obj.x===2);
            "passed"
        "#, false).unwrap();
        assert!(
            matches!(result, Completion::Value(ref v) if v=="passed"),
            "{tier:?}"
        );
    }
}
