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

#[test]
fn cached_elements_follow_live_backing_and_view_kind() {
    check(
        r#"
        function assert(v) { if (!v) throw Error("view"); }
        function put(a,k,v) { return a[k]=v; }
        function read(a,k) { return a[k]; }
        function stack(h,k,v) { return h.a[k]=v; }
        function fetch(h,k) { return h.a[k]; }
        let ctors=[Uint8Array, Int8Array, Uint16Array, Int16Array, Uint32Array,
                   Int32Array, Float32Array, Float64Array, Uint8ClampedArray];
        let vals=[-0, -257.75, 4294967295, 1.25, NaN, Infinity, -Infinity, 3.5];
        for (let C of ctors) {
            let a = new C(9), h={a};
            for (let i=0;i<160;i++) {
                let v=vals[i%vals.length], k=i%9;
                let ref=new C([v])[0];
                assert(Object.is(put(a,k,v),v) && Object.is(fetch(h,k),ref));
                assert(Object.is(stack(h,-0,v),v) && Object.is(read(a,0),ref));
            }
        }
        let buf = new ArrayBuffer(16,{maxByteLength:1024});
        let fixed=new Uint16Array(buf,4,4), live=new Uint8Array(buf,4);
        for(let i=0;i<120;i++) {put(fixed,1,i);assert(read(live,2)===i);}
        buf.resize(8);
        put(fixed,0,70);
        assert(read(fixed,0)===undefined && read(live,0)===0);
        buf.resize(1024);
        put(live,1019,50);
        assert(read(live,1019)===50 && read(fixed,1)===119);
        let replacement=buf.transfer();
        put(live,0,13);
        assert(read(live,0)===undefined && new Uint8Array(replacement)[4]===0);
        let other=new Uint8Array(4);
        put(other,0,47);
        $262.detachArrayBuffer(other.buffer);
        assert(read(other,0)===undefined);
        let shared=new Uint8Array(new SharedArrayBuffer(2));
        put(shared,0,25);
        assert(Atomics.load(shared,0)===25);
        let many=[];
        for(let i=0;i<400;i++){let a=new Uint32Array(1);many.push(a);put(a,0,i);}
        for(let i=399;i>=0;i--)assert(read(many[i],0)===i);
        'passed'
        "#,
    );
}

#[test]
fn cached_typed_length_rechecks_bounds_and_prototype_descriptors() {
    check(
        r#"
        function check(v) { if(!v)throw Error("length"); }
        function size(a){return a.length;}
        function nested(h){return h.a.length;}
        let b=new ArrayBuffer(8,{maxByteLength:32}), a=new Uint8Array(b), h={a};
        for(let i=0;i<200;i++)check(size(a)===8 && nested(h)===8);
        b.resize(19);
        check(size(a)===19 && nested(h)===19);
        let calls=0;
        Object.defineProperty(a,'length',{configurable:true,get(){calls++;return 42;}});
        check(size(a)===42 && nested(h)===42 && calls===2);
        delete a.length;
        check(size(a)===19);
        Object.defineProperty(Uint8Array.prototype,'length',{configurable:true,value:23});
        check(size(a)===23 && nested(h)===23);
        delete Uint8Array.prototype.length;
        check(size(a)===19);
        let proto=Object.getPrototypeOf(Uint8Array.prototype);
        let desc=Object.getOwnPropertyDescriptor(proto,'length');
        Object.defineProperty(proto,'length',{configurable:true,get(){return this===a?33:22;}});
        check(nested(h)===33);
        Object.defineProperty(proto,'length',desc);
        check(size(a)===19);
        Object.setPrototypeOf(a,{length:64});
        check(size(a)===64 && nested(h)===64);
        'passed'
        "#,
    );
}

#[test]
fn typed_allocations_use_byte_limits_and_large_stores_wrap() {
    check(
        r#"
        let n = (1 << 20) + 7;
        let a = new Float32Array(n);
        a[n-1] = 1.25;
        let b = new Uint8Array(a);
        if (a.byteLength !== 4*n || b[n-1] !== 1 || b[0] !== 0) throw Error("allocation");
        let buf = b.buffer.transfer(n+1);
        if (b.length || new Uint8Array(buf)[n-1] !== 1) throw Error("transfer");
        let threw = false;
        try { new Float64Array(2 ** 48); } catch (e) { threw = e instanceof RangeError; }
        if (!threw) throw Error("limit");
        function put(a, v) { a[0] = v; return a[0]; }
        let x = new Uint32Array(1);
        for (let j = 0; j < 40; ++j) {
            if (put(x, 2**64 + 4096) !== 4096 || put(x, -(2**64 + 4096)) !== 4294963200 ||
                put(x, Infinity) !== 0 || put(x, NaN) !== 0) throw Error("wrap");
        }
        "passed";
        "#,
    );
}

#[test]
fn indexed_leaf_calls_recheck_fields_indices_and_aliases() {
    check(
        r#"
        function read(o, i) { return o.bias + o.samples[i + o.start] * 2; }
        function pair(i) { return this.samples[i] + this.samples[i + 1]; }
        let o = {bias:3, samples:new Uint8Array([2,5,7]), start:1, pair};
        for (let i=0; i<500; ++i) {
            if (read(o, i & 1) !== ((i & 1) ? 17 : 13) || o.pair(0) !== 7) throw Error("warm");
        }
        o.samples = new Float64Array([3.25, -4, 2]);
        if (read(o,0) !== -5 || o.pair(0) !== -0.75) throw Error("kind");
        if (!Number.isNaN(read(o,9)) || !Number.isNaN(read(o,0.25))) throw Error("index");
        let count = 0;
        let key = {valueOf(){ ++count; o.samples = [10,20]; return 0; }};
        if (read(o,key) !== -5 || count !== 1 || read(o,0) !== 43) throw Error("order");
        Object.defineProperty(o, "samples", {get(){++count;return [1,7]}});
        if (read(o,0) !== 17 || count !== 2) throw Error("getter");
        let p = {bias:3, samples:null, start:0};
        try { read(p,0); throw Error("missing throw"); } catch(e) {
            if (!(e instanceof TypeError)) throw e;
        }
        "passed";
        "#,
    );
}

#[test]
fn polymorphic_calls_keep_identity_receiver_and_exception_state() {
    check(
        r#"
        let table = [
            function(x){return this.k+x}, function(x){return this.k+x+1},
            function(x){return this.k+x+2}, function(x){return this.k+x+3},
            function(x){return this.k+x+4}, function(x){return this.k+x+5},
            function(x){return this.k+x+6}, function(x){return this.k+x+7},
            function(x){if (x < 0) throw this; return this.k+x+8}
        ];
        function run(t, i, x) { return t[i](x); }
        function closure(b) { return function(x) { return this.k + x + b; }; }
        for (let j=0; j<300; ++j) {
            table.k = j;
            table[2] = closure(j);
            for (let i=0; i<table.length; ++i) {
                if (run(table, i, 11) !== j+11+(i===2 ? j : i)) throw Error("dispatch");
            }
            try { run(table,8,-1); throw Error("missing throw"); }
            catch(e) { if (e !== table) throw e; }
        }
        let n = 0;
        if (run(table,0,{valueOf(){++n;return 2}}) !== 301 || n !== 1) throw Error("coerce");
        "passed";
        "#,
    );
}

#[test]
fn numeric_loops_resume_at_guard_failures_without_replaying_writes() {
    check(
        r#"
        function reduce(o, d) {
            let x = 0;
            for(let j=0; j<o.data.length; ++j) x = (x+o.data[j]) % d;
            return x;
        }
        function overshoot(o, n) {
            let x=0;
            for(let j=0; j<n; ++j) x=x+o.data[j];
            return x;
        }
        function mod(n,d) {
            let x=0;
            for(let i=0; i<n; ++i) x=(x+i)%d;
            return x;
        }
        let o = {data:new Float64Array([1,2,3,4,5,6,7,8,9])};
        for(let k=0;k<200;++k) {
            if(reduce(o,13)!==6 || overshoot(o,9)!==45 || mod(10,13)!==6) throw Error("warm");
        }
        o.data[5]=0.25;
        if(reduce(o,13)!==0.25 || reduce(o,2.5)!==1.75) throw Error("fraction");
        if(!Number.isNaN(overshoot(o,10)) || !Number.isNaN(mod(3,0))) throw Error("bail");
        let gets=0;
        Object.defineProperty(o.data,"length",{get(){++gets;return 3}});
        if(reduce(o,13)!==6 || gets!==4) throw Error("length");
        let calls=0;
        let v = {valueOf(){++calls;return 7}};
        if(mod(10,v)!==3 || calls!==10) throw Error("coercion");
        "passed";
        "#,
    );
}

#[test]
fn compound_stores_preserve_descriptors_aliasing_and_conversion_order() {
    check(
        r#"
        function step(o,x) { "use strict"; o.total += x + o.bias; }
        function update(x) { this.total += x >> this.shift; }
        let o = {total:1, bias:2, shift:2, update};
        for(let i=0; i<300; ++i) { step(o,1); o.update(8); }
        if (o.total !== 1501) throw Error("warm");
        let calls=0;
        step(o,{valueOf(){ ++calls; o.total=10; return 20; }});
        if (o.total !== 1523 || calls !== 1) throw Error("conversion");
        o.total = "prefix";
        step(o,3);
        if(o.total !== "prefix5") throw Error("string");
        o.total = Infinity;
        step(o,-Infinity);
        if(!Number.isNaN(o.total)) throw Error("NaN");
        o.total=40;
        Object.defineProperty(o,"bias",{get(){++calls; o.total=1; return 4;}});
        step(o,5);
        if(o.total !== 49 || calls !== 2) throw Error("get");
        Object.defineProperty(o,"total",{writable:false});
        try { step(o,7); throw Error("missing throw"); } catch(e) {
            if(!(e instanceof TypeError) || calls !== 3) throw e;
        }
        "passed";
        "#,
    );
}

#[test]
fn dense_misses_keep_sparse_keys_prototypes_and_typed_receivers_separate() {
    check(
        r#"
        function store(a, i, v) { return a[i] = v; }
        let x=[], y=[], view=new Uint8Array(130);
        for(let i=0; i<130; i++) {
            store(x, i, i);
            store(y, i, i+1);
            store(view, i, i+256);
        }
        if(x[64] !== 64 || y["64"] !== 65 || view[64] !== 64) throw Error("keys");
        delete x[64];
        let hits=0;
        let proto=Object.create(Array.prototype);
        Object.defineProperty(proto,"64",{set(v){++hits;this.saved=v}});
        Object.setPrototypeOf(x,proto);
        if(store(x,64,777) !== 777 || x.saved !== 777 || hits !== 1) throw Error("setter");
        store(y, 16383, "before");
        store(y, 16384, "after");
        store(y, 1000000, "sparse");
        if (y.length !== 1000001 || y["16383"] !== "before" || y["16384"] !== "after"
            || y["1000000"] !== "sparse" || x.length !== 130) throw Error("sparse");
        "passed";
        "#,
    );
}

#[test]
fn cached_code_units_preserve_surrogates_and_overrides() {
    check(
        r#"
        function read(s, k) { return s.charCodeAt(k); }
        let s = "µ".repeat(80) + "😀" + "\udc01";
        for (let i=0; i<240; ++i) {
            if (read(s,80)!==0xd83d || read(s,81)!==0xde00 || read(s,82.9)!==0xdc01 ||
                read(s,NaN)!==181 || read(s,-0.5)!==181 || !Number.isNaN(read(s,Infinity)) ||
                !Number.isNaN(read(s,-1)) || !Number.isNaN(read(s,83))) throw Error("units");
            if(i%8===0) read(String(i).repeat(70)+"ä",1);
        }
        let calls=0;
        if(read(s,{valueOf(){++calls; return 81}})!==0xde00 || calls!==1) throw Error("index");
        const orig = String.prototype.charCodeAt;
        String.prototype.charCodeAt = String.prototype.codePointAt;
        if(read(s,80)!==0x1f600) throw Error("identity");
        String.prototype.charCodeAt = function(){++calls;return 91};
        if(read(s,80)!==91 || calls!==2) throw Error("override");
        String.prototype.charCodeAt = orig;
        if(read(s,80)!==0xd83d) throw Error("restore");
        "passed";
        "#,
    );
}
