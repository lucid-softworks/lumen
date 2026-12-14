use lumen::{bytecode::Tier, Completion, Engine};

fn check(source: &str) {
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

#[test]
fn numeric_stores_respect_live_views_and_coercions() {
    check(
        r#"
        function check(b) { if (!b) throw Error("store"); }
        function put(a,k,x) { return a[k] = x; }
        function write(holder,k,x) { holder.view[k] = x; }
        let buf = new ArrayBuffer(8, {maxByteLength:16});
        let bytes = new Uint8Array(buf), view = new Uint8ClampedArray(buf,2,4);
        let holder = {view};
        for (let i=0; i<300; i++) {
            check(put(bytes,2,i+256) === i+256 && view[0] === (i & 255));
            write(holder,-0,2.5);
            check(bytes[2] === 2);
        }
        buf.resize(4);
        write(holder,0,77);
        check(bytes[2] === 2 && view[0] === undefined);
        buf.resize(12);
        write(holder,0,99);
        check(bytes[2] === 99);
        let calls=0, value={valueOf(){calls++;buf.resize(1);return 7}};
        check(put(view,0,value) === value && calls === 1);
        put(view,100,value);
        check(calls===2);
        let big=new BigInt64Array(1), threw=false;
        try { put(big,0,1); } catch(e) { threw=e instanceof TypeError; }
        check(threw && put(big,0,3n)===3n && big[0]===3n);
        let immutable=new Uint8Array(new ArrayBuffer(2).transferToImmutable());
        check(put(immutable,0,8)===8 && immutable[0]===0);
        check(!Reflect.set(immutable,0,value) && !Reflect.set(Object.create(immutable),4,value));
        check(calls===2);
        threw=false;
        try { (function(a){'use strict'; a[0]=7;})(immutable); }
        catch(e) { threw=e instanceof TypeError; }
        check(threw);
        $262.detachArrayBuffer(buf);
        check(put(bytes,0,8)===8 && bytes[0]===undefined);
        'passed'
        "#,
    );
}

#[test]
fn computed_calls_preserve_receiver_and_recheck_descriptors() {
    check(
        r#"
        function check(b) { if (!b) throw Error("dispatch"); }
        function call(a,k) { return a[k](3); }
        function first(x) { return this.n + x; }
        function second(x) { return this.n - x; }
        let a=[first,second]; a.n=10;
        for(let i=0;i<500;i++) check(call(a,i&1)===(i&1 ? 7 : 13));
        a[0]=second;
        check(call(a,-0)===7);
        let reads=0;
        Object.defineProperty(a,'0',{configurable:true,get(){reads++;return first}});
        check(call(a,0)===13 && reads===1);
        delete a[0];
        Object.setPrototypeOf(a,{0:second});
        check(call(a,0)===7);
        check(call(a,{toString(){reads++;return '1'}})===7 && reads===2);
        let thrown=false;
        try { call([1],0); } catch(e) { thrown=e instanceof TypeError; }
        check(thrown);
        function temporary(f) { return [f][0](); }
        function identity() { return this[0]; }
        for(let i=0;i<100;i++) check(temporary(identity)===identity);
        'passed'
        "#,
    );
}

#[test]
fn do_while_tests_once_per_completed_iteration() {
    check(
        r#"
        function copy(a) {
            let i=0, seen=[];
            outer: do {
                if (i===1) continue outer;
                seen.push(a[i]);
                if (i===3) break;
            } while (++i < a.length);
            return i + ':' + seen.join(',');
        }
        if (copy([4,5,6,7,8]) !== '3:4,6,7') throw Error('loop');
        if (copy([4,5,6]) !== '3:4,6') throw Error('exit');
        'passed'
        "#,
    );
}

#[test]
fn remainder_keeps_signed_zero_and_coercion_order() {
    check(
        r#"
        function rem(x,y) { return x%y; }
        for (let i=0;i<300;i++) if (rem(i,2)!==(i&1)) throw Error('integer');
        if (!Object.is(rem(-4,2),-0) || !Object.is(rem(-0,3),-0) ||
            !Number.isNaN(rem(1,0)) || !Number.isNaN(rem(Infinity,1)) ||
            rem(-1.5,Infinity)!==-1.5 || rem(5.25,2)!==1.25) throw Error('number');
        let log='';
        let x={valueOf(){log+='x';return 5}}, y={valueOf(){log+='y';return 3}};
        if (rem(x,y)!==2 || log!=='xy' || rem(7n,4n)!==3n) throw Error('coercion');
        let threw=false;
        try { rem(2n,1); } catch(e) { threw=e instanceof TypeError; }
        if (!threw) throw Error('mixed');
        'passed'
        "#,
    );
}
