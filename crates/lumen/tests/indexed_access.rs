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
        function combine(x,y) { "use strict"; x.bits ^= y.mask << y.shift; x.scale /= y.factor; }
        let x={bits:7,scale:30,mask:3,shift:2,factor:1};
        for(let i=0;i<501;i++) combine(x,x);
        if(x.bits!==11 || x.scale!==30) throw Error("alias");
        let reads=0;
        combine(x,{get mask(){ reads++; x.bits=42; return 2; },shift:1,factor:-0});
        if(reads!==1 || x.bits!==15 || x.scale!==-Infinity) throw Error("order");
        Object.defineProperty(x,"bits",{writable:false});
        try { combine(x,x); throw Error("missing throw"); } catch(e) {
            if(!(e instanceof TypeError)) throw e;
        }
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

#[test]
fn affine_streams_guard_length_growth_aliases_and_prototypes() {
    check(
        r#"
        function copy(a,b) {
            for(let i=0; i<a.length; ++i) b[i]=a[i];
            return b;
        }
        function calc(a,b,n) {
            let s=0;
            for(let i=0;i<n;i++) s+=a[i]*b[i];
            return s;
        }
        for(let C of [Int8Array, Uint8Array, Uint8ClampedArray, Int16Array, Uint16Array,
                      Int32Array, Uint32Array, Float32Array, Float64Array]) {
            let a=new C(72).subarray(3,70);
            a[0]=-5.25; a[1]=4294967295; a[4]=-0; a[66]=NaN;
            for(let k=0;k<20;k++) {
                let b=copy(a, k%2 ? [] : new Array(67));
                if(b.length!==67 || Object.keys(b).length!==67) throw Error("length");
                for(let j=0;j<67;j++) if(!Object.is(a[j],b[j])) throw Error("copy");
                b.push(99); delete b[3];
                if(b[67]!==99 || 3 in b) throw Error("mutation");
            }
        }
        let a=new Uint8Array([2,3,4]);
        if(calc(a,a,3)!==29 || !Number.isNaN(calc(a,a,4))) throw Error("bounds");
        let gets=0, sets=0;
        let p=Object.create(Array.prototype);
        Object.defineProperty(p, "1",{set(v){sets+=v}});
        let out=Object.setPrototypeOf([],p);
        copy(a,out);
        if(sets!==3 || out[1]!==undefined || out[2]!==4) throw Error("setter");
        Object.defineProperty(a,"length",{get(){++gets;return 2;}});
        if(copy(a,[]).join()!=="2,3" || gets!==3) throw Error("getter");
        let frozen=Object.freeze([]);
        copy(a,frozen);
        if(frozen.length!==0) throw Error("frozen");
        let holes=new Array(3);
        copy(holes,holes);
        if(!holes.hasOwnProperty("0") || holes[0]!==undefined) throw Error("alias");
        let x=new ArrayBuffer(8,{maxByteLength:16});
        let t=new Uint16Array(x);
        t[0]=77;
        if(copy(t,[]).length!==4) throw Error("first");
        x.resize(6);
        if(copy(t,[]).join()!=="77,0,0") throw Error("shrink");
        x.transfer();
        if(copy(t,[]).length!==0) throw Error("detach");
        "passed";
    "#,
    );
}

#[test]
fn conditional_return_guards_replay_effectful_calls_once() {
    check(
        r#"
        function skip() { if (this.x !== 7) { this.effects++; return this.x; } }
        function gate(x) { if (x.n < 0) return; return ++x.calls; }
        function ignore(a) {}
        function call(o) { return o.f(); }
        function pass(o) { return gate(o); }
        function empty(o,a) { return o.f(a); }
        let o = {x: 7, n: -1, effects: 0, calls: 0, f: skip};
        let e = {f: ignore};
        for(let i=0; i<3000; i++) {
            if (call(o)!==undefined || pass(o)!==undefined || empty(e,o)!==undefined) throw 1;
        }
        if (o.effects || o.calls) throw 2;
        o.x = NaN; o.n = NaN;
        if (!Number.isNaN(call(o)) || pass(o)!==1 || o.effects!==1) throw 3;
        let reads=0, conversions=0;
        Object.defineProperty(o,'x',{get(){ reads++; return 7; }});
        o.n={valueOf(){ conversions++; return -1; }};
        if (call(o)!==undefined || pass(o)!==undefined || reads!==1 || conversions!==1) throw 4;
        Object.defineProperty(o,'n',{get(){throw 51;}});
        try { pass(o); throw 5; } catch(exc) { if(exc!==51) throw exc; }
        if(empty(e,e)!==undefined || empty(e,ignore)!==undefined || empty(e,3)!==undefined) throw 6;
        o.f=function(){return 19;};
        if(call(o)!==19 || skip.call({x:2,effects:0})!==2) throw 7;
        'passed'
        "#,
    );
}

#[test]
fn forwarded_methods_revalidate_both_receivers_and_the_live_callee() {
    check(
        r#"
        function visit(x) {
            if (x.n<10) x.a();
            else if (x.n>=12) x.b();
            else x.calls+=5;
        }
        function run(x) { return visit(x); }
        function a(){ if (this.ready !== 1) this.calls++; }
        function b(){ if (this.ready === 0) this.calls+=2; }
        let proto = {a,b}, x = Object.create(proto);
        x.ready=1; x.n=0; x.calls=0;
        for (let i=0;i<5000;i++) {
            x.n=(i&1)*16;
            if (run(x)!==undefined) throw 1;
        }
        if(x.calls) throw 2;
        x.ready=0; run(x); x.n=3; run(x); x.n=NaN; run(x);
        if(x.calls!==8) throw 3;
        x.ready=1; x.n=0;
        proto.a=function(){this.calls+=11; return 42;};
        if(run(x)!==undefined || x.calls!==19) throw 4;
        x.a=a;
        Object.defineProperty(x,'ready',{get(){this.calls+=3;return 1;}});
        run(x);
        if(x.calls!==22) throw 5;
        Object.defineProperty(x,'a',{get(){this.calls++; throw 77;}});
        try { run(x); throw 6; } catch(e){ if(e!==77 || x.calls!==23) throw e; }
        'passed'
        "#,
    );
}

#[test]
fn integer_streams_keep_alias_order_and_unconverted_assignment_values() {
    check(
        r#"
        function copy(a,b,n) {
            let last=0;
            for(let i=0;i<n;i++) last=(b[i]=a[i]*2+1);
            return last;
        }
        function update(a) {
            for(let i=0;i<a.length;i++) a[i]=a[i]*-3+0.5;
        }
        let values=new Float64Array(1024);
        for(let i=0;i<1024;i++) values[i]=[0.5,-1.75,NaN,Infinity,2**63+4096,-(2**70+2**20),2**94,4294967301][i&7];
        for (let T of [Int8Array,Uint8Array,Int16Array,Uint16Array,Int32Array,Uint32Array,Uint8ClampedArray,Float32Array,Float64Array]) {
            let result=new T(1024), cell=new T(1);
            if(copy(values,result,1024)!==8589934603) throw 'assignment';
            update(result);
            for(let i=0;i<result.length;i++){
                cell[0]=values[i]*2+1;
                cell[0]=cell[0]*-3+0.5;
                if(!Object.is(result[i],cell[0]))throw 'conversion '+i;
            }
        }
        let buf=new ArrayBuffer(512), a=new Uint8Array(buf), b=new Uint8Array(buf,1);
        a[0]=1;
        copy(a,b,511);
        if(a[2]!==7 || a[510]!==255) throw 'overlap';
        let c=new Uint16Array(buf);
        copy(a,c,256);
        if(c[0]!==3 || c[1]!==1 || c[2]!==3) throw 'width';
        'passed'
        "#,
    );
}

#[test]
fn leaf_assignment_commits_after_operand_and_descriptor_checks() {
    check(
        r#"
        function assign(o,v){ "use strict"; o.x=o.y+v; }
        function write(o,v){ return assign(o,v); }
        function inc(v){ this.x=this.x+v; }
        function call(o,v){ return o.inc(v); }
        let obj={x:0,y:5,inc}, log=[];
        for(let i=0;i<4000;i++) {
            if(write(obj,i)!==undefined || call(obj,2)!==undefined || obj.x!==i+7) throw 'result';
        }
        obj.x={old:true};
        write(obj,5);
        if(obj.x!==10) throw 'owner';
        write(obj,NaN);
        if(!Number.isNaN(obj.x))throw 'NaN';
        write(obj,{valueOf(){log.push(1);obj.x=12;return 2;}});
        if(obj.x!==7 || log.length!==1)throw 'conversion';
        Object.defineProperty(obj,"x",{get(){log.push(2);return 9;},set(v){log.push(v);}});
        call(obj,5);
        write(obj,6);
        if(log.join()!=="1,2,14,11")throw 'effects';
        Object.defineProperty(obj,'x',{value:8,writable:false});
        try { write(obj,1); throw 1; } catch(e){ if(!(e instanceof TypeError)) throw e; }
        'passed'
        "#,
    );
}

#[test]
fn first_call_field_hints_never_read_a_getter_or_pin_the_argument() {
    check(
        r#"
        function sum(x,n,reassign) {
            let total=0;
            if(reassign)x=this.other;
            for(let i=0;i<n;i++){
                total+=x.field*2+this.bias;
                if(i===5)this.next(x);
            }
            return total;
        }
        let log=[], other={field:3}, self={other,bias:1,sum,next(x){
            Object.defineProperty(x,'field',{get(){log.push('get');return 8;},configurable:true});
        }};
        let ignored={get field(){throw 'unexpected read';}};
        if(self.sum(ignored,10,true)!==110 || log.length!==4) throw 'guard';
        let p=new Proxy({field:5},{get(t,k){log.push(k);return t[k];}});
        if(self.sum(p,3,false)!==33 || log.length!==7)throw 'proxy';
        let first={field:6};
        if(self.sum(first,10,false)!==146 || log.length!==11)throw 'transition';
        'passed'
        "#,
    );
}

#[test]
fn chained_assignment_preserves_value_and_setter_order() {
    check(
        r#"
        function assign(o,v) { "use strict"; return o.a=o.b=o.c=v; }
        let o={a:1,b:2,c:3};
        for(let i=0;i<3000;i++){
            let v=[true,false,null,undefined,-0,17,NaN,'x',o][i%9];
            if(!Object.is(assign(o,v),v) || !Object.is(o.a,v) ||
               !Object.is(o.b,v) || !Object.is(o.c,v))throw 1;
        }
        let log=[];
        Object.defineProperty(o,'c',{set(v){log.push('c'+v);}});
        Object.defineProperty(o,'b',{set(v){log.push('b'+v); throw 74;}});
        let before=o.a;
        try {assign(o,21);throw 2;}catch(e){if(e!==74)throw e;}
        if(log.join()!=='c21,b21'||o.a!==before)throw 3;
        'passed'
        "#,
    );
}

#[test]
fn scatter_stores_recheck_field_views_on_each_entry() {
    check(
        r#"
        function scatter(o,n,offset) {
            for (let i=0;i<n;++i) o.data[(i*7)+offset]=i*109.5;
        }
        let obj={data:new Uint8Array(8192)};
        for(let k=0;k<24;k++)scatter(obj,1000,k&3);
        if(obj.data[703]!==198)throw 'initial';
        let view=new Uint16Array(80);
        obj.data=view;
        scatter(obj,30,-7);
        if(view[0]!==109||view[70]!==1204)throw 'offset';
        for(let key of [NaN, Infinity,-Infinity,0.5,1e20])scatter(obj,20,key);
        if(Object.keys(view).length!==80||view[0]!==109)throw 'invalid keys';
        let buf=new ArrayBuffer(64,{maxByteLength:256});
        obj.data=new Uint8Array(buf);
        scatter(obj,32,0);
        buf.resize(0); scatter(obj,32,0);
        buf.resize(128);scatter(obj,32,0);
        if(obj.data[70]!==71)throw 'resize';
        let calls=0;
        Object.defineProperty(obj,'data',{get(){calls++;return view;}});
        scatter(obj,200,0);
        if(calls!==200)throw 'effects';
        let plain={data:[]};
        scatter(plain,3,0.5);
        if(plain.data['7.5']!==109.5)throw 'ordinary keys';
        'passed'
        "#,
    );
}

#[test]
fn leaf_view_calls_recheck_guards_before_the_only_write() {
    check(
        r#"
        function assert(b) { if (!b) throw Error("leaf"); }
        let hits=0;
        function test(){ hits++; return false; }
        function load(o,i){ if(o.ready || test()) return o.data[i+o.start]; return -1; }
        function save(o,i,v){ if(o.ready || test()) o.data[i+o.start]=v; }
        function put(i,v){ this.data[i]=v; }
        function write(o,i,v){ o.data[i]=v; }
        let o={ready:true,data:new Uint8Array(8),start:1,put};
        function run(o,n) {
            for(let i=0;i<n;i++) {
                assert(save(o,1,i+256)===undefined && load(o,1)===(i&255));
                assert(o.put(3,i)===undefined && o.data[3]===(i&255));
                write(o,5,-i); assert(o.data[5]===(-i&255));
            }
        }
        run(o,800);
        assert(hits===0);
        o.ready=false; save(o,1,90); assert(load(o,1)===-1 && hits===2 && o.data[2]===31);
        o.ready=true;
        for(let Kind of [Int8Array,Uint16Array,Int16Array,Uint32Array,Int32Array,
                         Float32Array,Float64Array,Uint8ClampedArray]) {
            o.data=new Kind(6);
            for(let v of [-0,NaN,Infinity,-Infinity,0.5,-2.75,4294967300,1e30]) {
                save(o,1,v); assert(Object.is(load(o,1),new Kind([v])[0]));
            }
        }
        let buf=new ArrayBuffer(8,{maxByteLength:16}); o.data=new Uint8Array(buf);
        run(o,300); buf.resize(1);
        save(o,1,7); assert(load(o,1)===undefined);
        buf.resize(8); save(o,1,42); assert(load(o,1)===42);
        save(o,1.5,22); assert(load(o,1.5)===undefined && load(o,1)===42);
        let old=o.data;
        save(o,1,{valueOf(){o.data=new Uint8Array(8); hits++;return 17}});
        assert(hits===3 && old[2]===17 && o.data[2]===0);
        Object.defineProperty(o,'ready',{get(){hits++;return true}});
        let calls=0; o.data=new Proxy({}, {set(t,k,v){calls++;t[k]=v;return true}});
        save(o,1,28); assert(calls===1 && hits===4 && load(o,1)===28 && hits===5);
        "passed"
        "#,
    );
}

#[test]
fn mixed_strides_preserve_order_overlaps_and_last_partial_body() {
    check(
        r#"
        function check(b) {if(!b)throw Error("stride")}
        function copy(a,b,n) {
            var i=0,j=-0;
            while(i<n) {
                b[i++]=a[j++]+1;
                b[i++]=a[j++]+2;
                i++;
            }
            return i*1000+j;
        }
        function reference(a,b,n) {
            let i=0,j=0;
            while(i<n) {
                b[i]=a[j]+1;
                b[i+1]=a[j+1]+2;
                i+=3;j+=2;
            }
            return i*1000+j;
        }
        for(let n of [1,2,3,4,59,60,61,120,122,124]) {
            let a=new Uint8Array(123),b=new Uint8Array(123);
            a.fill(255);b.fill(255);
            check(copy(a,a.subarray(1),n)===reference(b,b.subarray(1),n));
            check(a.join()===b.join());
        }
        function split(a,b,n) {
            var i=0,j=0;
            while (i<=n) {
                b[++j]=a[i++];
                b[++j]=a[i++];
            }
            return i+j;
        }
        let a=[5,6,7,8], b=[0,0,0,0,0];
        check(split(a,b,2)===8 && b.join()==="0,5,6,7,8");
        let seen="";
        Object.defineProperty(a,"3",{get(){seen+=b[3];return 13}});
        b.fill(0);check(split(a,b,2)===8 && b[4]===13 && seen==="7");
        let sparse=[];check(copy(a,sparse,2)===3002);
        check(sparse.length===2 && !(2 in sparse));
        "passed"
        "#,
    );
}

#[test]
fn multiple_leaf_effects_have_no_observable_preflight_or_replay() {
    check(
        r#"
        function check(b){if(!b)throw Error('multiple writes')}
        function update(o) {
            var tmp=(o.a+o.b)&65535;
            o.a=tmp;
            o.small=tmp<4;
            o.b=(o.a^o.b)>>>2;
            o.x=o.y=false;
        }
        function divide() {
            this.a=this.a/this.b;
            this.small=this.a!==this.a;
            this.b=this.a*2;
        }
        function call(o,n) { for(let i=0;i<n;i++)update(o); }
        let o={a:1,b:2,small:false,x:true,y:true,divide};
        let a=1,b=2;
        for(let i=0;i<1200;i++){
            a=(a+b)&65535; b=(a^b)>>>2;
            update(o);
            check(o.a===a && o.b===b && o.small===(a<4) && !o.x && !o.y);
        }
        for(let i=0;i<400;i++) {
            o.a=i; o.b=2; o.divide(); check(o.a===i/2 && o.b===i && !o.small);
        }
        o.a=o.b=0; o.divide(); check(o.small && isNaN(o.a) && isNaN(o.b));
        o.a=-0; o.b=1; o.divide(); check(Object.is(o.a,-0) && Object.is(o.b,-0));
        o.a=1; o.b=2; let effects="";
        Object.defineProperty(o,"y",{configurable:true,set(v){effects+="y"+this.a;this.a=7}});
        call(o,1); check(effects==="y3" && o.a===7 && o.b===0);
        Object.defineProperty(o,"b",{get(){effects+="b";return 3},set(v){effects+="s"+v}});
        update(o); check(effects==="y3bbs2y10");
        let p={a:2,b:3,small:false,x:true,y:true};
        Object.defineProperty(p,"b",{writable:false});
        update(p); check(p.a===5 && p.b===3 && !p.x && !p.y);
        let owner={}; p.x=owner; update(p); check(p.x===false && owner!==p.x);
        let q={a:8,b:5,small:false,x:true,y:true};
        Object.defineProperty(q,"y",{set(){throw Error("late")}});
        let threw=false;try{update(q)}catch(e){threw=e.message==="late"}
        check(threw && q.a===13 && q.b===2 && q.x===true);
        "passed"
        "#,
    );
}

#[test]
fn alternate_layout_requires_all_slots_and_fresh_descriptors() {
    check(
        r#"
        function inc(o) { o.x=o.x+1; o.y=o.x+o.y; o.flag=o.y>9; }
        function run(o,n){for(let i=0;i<n;i++) inc(o)}
        function check(v){if(!v)throw Error("alternate")}
        let a={x:0,y:0,flag:false}, b={x:0,y:0,flag:false,z:11};
        run(a,400); run(b,400);
        check(a.x===400 && a.y===80200 && b.y===a.y && b.flag===true && b.z===11);
        let c={x:1,other:88,flag:false,y:3};
        run(c,30); check(c.y===498 && c.other===88 && c.x===31);
        let seen="";
        Object.defineProperty(b,"flag",{set(v){seen+=this.x+"/"+this.y+"/"+v}});
        inc(b); check(seen==="401/80601/true");
        Object.defineProperty(a,"y",{writable:false});
        run(a,2); check(a.x===402 && a.y===80200);
        let d=Object.create({y:7});d.x=2;d.flag=false;
        inc(d);check(d.y===10 && d.flag && Object.hasOwn(d,"y"));
        "passed"
        "#,
    );
}

#[test]
fn scalar_blocks_recover_locals_and_stop_at_observable_effects() {
    check(
        r#"
        function check(ok) { if(!ok) throw Error("blocks"); }
        function batch(k) {
            let v=this.a >>> this.shift;
            this.b+=v;
            this.a+=this.b;
            this.c+=v;
            if(k) this.log();
            return v;
        }
        function accumulate(x) {
            this.b+=x;
            this.c+=x;
            this.a=this.b+this.c;
            return this.a;
        }
        let events="";
        let o={a:4,b:0,c:1,shift:1,batch,accumulate,log(){events+=this.a}};
        for(let i=0;i<400;i++){
            o.a=4;o.b=0;o.c=1;
            check(o.batch(false)===2 && o.a===6 && o.b===2 && o.c===3);
            check(o.accumulate(4)===13 && o.b===6 && o.c===7);
        }
        o.a=4;o.b=0;o.c=1;
        Object.defineProperty(o,"c",{get(){events+="g"+this.a;return 1},set(v){events+="s"+v;this.a++}});
        check(o.batch(true)===2 && events==="g6s37" && o.b===2);
        let input={valueOf(){events+="v";return 1}};
        check(o.accumulate(input)===4 && events==="g6s37vg7vs2g8");
        let other={a:2,b:"!",c:1,shift:0,batch};
        check(other.batch(false)===2 && other.a==="2!2" && other.b==="!2" && other.c===3);
        "passed"
        "#,
    );
}

#[test]
fn borrowed_lookup_retries_with_the_original_receiver_and_index_order() {
    check(
        r#"
        function check(v){if(!v)throw Error("lookup")}
        function invoke(o,x){return o.calls[o.key](x)}
        function read(o,key){return o.bytes[key]}
        function first(){return this.bytes[0]}
        let a=[function(x){return this.label+x}], b=[function(x){return x+this.label}];
        a.label="old"; b.label="new";
        let o={calls:a,key:0,bytes:new Uint8Array([21,44]),first};
        for(let i=0;i<600;i++){
            check(invoke(o,i)==="old"+i && read(o,i&1)===(i&1?44:21) && o.first()===21);
        }
        let effects="";
        Object.defineProperty(o,"key",{get(){effects+="k";o.calls=b;return 0},configurable:true});
        check(invoke(o,17)==="old17" && effects==="k");
        Object.defineProperty(b,"0",{get(){effects+="g";return function(x){return this===b && x}}});
        check(invoke(o,18)===18 && effects==="kkg");
        let old=o.bytes;
        check(read(o,{toString(){o.bytes=null;effects+="v";return 1}})===44 && effects==="kkgv");
        o.bytes=old; old.buffer.transfer();
        check(o.first()===undefined);
        o.bytes=[31,,54];
        Object.setPrototypeOf(o.bytes,{get 1(){effects+="p";return this[0]}});
        check(read(o,1)===31 && effects==="kkgvp");
        "passed"
        "#,
    );
}
