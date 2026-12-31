//! Compare register-resident loops and their exits with the interpreter.
use lumen::{bytecode::Tier, Completion, Engine};

fn check(source: &str) {
    let run = |tier| {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(source, false).unwrap() {
            Completion::Value(v) => v,
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    };
    assert_eq!(run(Tier::Jit), run(Tier::Interp));
}

#[test]
fn numeric_loop_comparisons_updates_and_guard_misses() {
    check(
        r#"
        function up(n) {
            let s=0, i=0;
            for (; i<n; i++) s+=i*i*0.5-i;
            return [s,i];
        }
        function down(n) {
            let s=0;
            while(n>=0) { s+=n/2; n--; }
            return [s,n];
        }
        function unordered(x) {
            let i=0;
            while (x>0) { i++; x=x/(2-i); x=x-x+1; }
            return i;
        }
        function add(s) {
            for(let i=0;i<=8;i++) s+=i;
            return s;
        }
        let calls=0;
        let limit={valueOf(){calls++;return 5;}};
        [up(50),up(0),up(limit),calls,down(7),down(NaN),unordered(1),
         add(0),add("prefix"),add(-0)].join("|")
    "#,
    );
}

#[test]
fn bitwise_exits_restore_partial_expressions_and_prior_writes() {
    check(
        r#"
        function bits(x) {
            let s=0;
            for(let i=0;i<10;i++) {
                s+=3;
                s+=x ^ i;
                x*=100000;
            }
            return [s,x];
        }
        function shifts(x) {
            let s=0;
            for(let i=0;i<12;i++) {
                s+=i >>> x;
                x*=100000;
            }
            return [s,x];
        }
        function mix(n) {
            let s=0;
            for(let i=0;i<n;i++) {
                s+=i*2-1;
                s^=i&7;
                s|=i<<3;
                s=s>>1;
            }
            return s;
        }
        const out=[mix(120)];
        for(const x of [0,1.75,-2,NaN,Infinity,-Infinity,2**63,-(2**63)]) {
            out.push(bits(x),shifts(x));
        }
        out.join("|")
    "#,
    );
}

#[test]
fn speculative_integer_overflow_signed_zero_and_unsigned_results() {
    check(
        r#"
        function shift(n) {
            let s=0;
            for (let i=0;i<n;i++) s=(s<<1)^i;
            return s;
        }
        function add(x) {
            for(let i=0;i<8;i++) x+=i|1;
            return x;
        }
        function mul(x) {
            for(let i=0;i<4;i++) x*=2-(i&3);
            return Object.is(x,-0);
        }
        function unsigned(x) {
            for(let i=0;i<4;i++) x=(x-i)>>>0;
            return x;
        }
        [shift(5000),add(2147483640),add(-0),add(0.125),add(NaN),
         add(-2147483648),mul(-1),mul(1),unsigned(2)].join('|')
    "#,
    );
}

#[test]
fn native_calls_and_fields_recheck_identity_shape_and_descriptors() {
    check(
        r#"
        function inc(x){return x+1;}
        function run(f,x){return f(x);}
        function root(o,x){return o.sqrt(x);}
        function store(o,x){'use strict'; o.x=x;return o.x;}
        function set(x){this.x=x;}
        const a={x:0,set}, b={y:0,x:0,set};
        for(let i=0;i<500;i++){
            run(inc,i);root(Math,i);store(i&1?a:b,i);a.set(i);
        }
        const out=[a.x,b.x,run(x=>x-1,5),root({sqrt:x=>x+10},4),
                   Object.is(root(Math,-0),-0),root(Math,-1)];
        let calls=0;
        out.push(root(Math,{valueOf(){calls++;return 9;}}),calls);
        const alias=Math.sqrt;
        alias.sqrt=alias;
        out.push(root(alias,16));
        let old={};
        out.push(store(a,old)===old,store(a,3),store(a,NaN),store(a,7));
        Object.defineProperty(a,"x",{set(v){calls+=v;},get(){return calls;}});
        out.push(store(a,10));
        a.set(20);
        out.push(calls);
        Object.defineProperty(b,"x",{writable:false});
        try{store(b,42);}catch(e){out.push(e.name);}
        out.push(b.x);
        const proxy=new Proxy({x:1},{set(t,k,v){calls++;t[k]=v+2;return true;}});
        out.push(store(proxy,8),calls);
        out.join('|')
    "#,
    );
}

#[test]
fn hoisted_reads_follow_live_values_and_accessor_changes() {
    check(
        r#"
        var scale = 2;
        let bias = 3, hits = 0;
        function linear(n) {
            let sum=0;
            for(let i=0;i<n;i++) sum+=scale*i+bias;
            return sum;
        }
        function chain(root,n) {
            let sum=0;
            for(let i=0;i<n;i++) sum+=root.child.leaf.x;
            return sum;
        }
        const root={child:{leaf:{x:4}}};
        const out=[linear(40),chain(root,40)];
        scale=-1; bias=0.5; root.child={leaf:{x:8}};
        out.push(linear(40),chain(root,40));
        Object.defineProperty(root.child,"leaf",{get(){return {x:++hits}}});
        out.push(chain(root,12),hits);
        bias="a"; out.push(linear(4));
        out.join("|")
    "#,
    );
}

#[test]
fn loop_writes_commit_on_exit_and_before_conversion_bailout() {
    check(
        r#"
        let counter=30;
        function count(n) { for(let i=0;i<n;i++) counter--; return counter; }
        function update(o,n) { for(let i=0;i<n;i++) o.x=o.x+i; return o.x; }
        function bits(o,x) {
            let sum=0;
            for(let i=0;i<12;i++) {
                o.x=o.x+i;
                sum+=x^i;
                x*=100000;
            }
            return [sum,o.x];
        }
        function divide(o,n) { for(let i=0;i<n;i++) o.x=o.x/(i-2); return o.x; }
        let out=[count(12),count(0),count(9),update({x:2},12),bits({x:3},7),
                 divide({x:0},5),update(Object.freeze({x:3}),5)];
        let hits=0, v=1;
        let accessor={get x(){hits++;return v},set x(x){hits++;v=x}};
        out.push(update(accessor,8),hits);
        counter="5";out.push(count(3));
        out.join("|")
    "#,
    );
}

#[test]
fn loop_call_guards_and_partial_argument_exits() {
    check(
        r#"
        function f(x,y) { const p={x:x,y:y}; return p.x*p.x+p.y*p.y; }
        function run(n,x) {
            let sum=0;
            for(let i=0;i<n;i++) {
                sum+=f(x&255,3);
                x*=100000;
            }
            return sum;
        }
        function roots(n) {
            let sum=0;
            for(let i=0;i<n;i++) sum+=Math.sqrt(i);
            return sum;
        }
        let hits=0, out=[];
        for(let i=0;i<200;i++) run(5,1);
        out.push(run(12,3),roots(100));
        f=function(x,y){hits++;return x-y};
        Math.sqrt=function(x){hits++;return x+1};
        out.push(run(12,3),roots(12),hits);
        Object.defineProperty(Math,"sqrt",{get(){hits++;return x=>x*2}});
        out.push(roots(12),hits);
        out.join("|")
    "#,
    );
}

#[test]
fn method_loops_revalidate_receiver_arguments_and_callee() {
    check(
        r#"
        "use strict";
        function plus(i) { return this.x+i; }
        function dot(v) { return this.x*v.x+this.y*v.y+v.x; }
        function varying(o,n) {
            let sum=0;
            for(let i=0;i<n;i++) sum+=o.plus(i);
            return sum;
        }
        function fixed(o,v,n) {
            let sum=0;
            for(let i=0;i<n;i++) sum+=o.dot(v);
            return sum;
        }
        let hits=0, o={x:2,y:3,plus,dot}, v={x:4,y:5};
        for(let k=0;k<150;k++){varying(o,10);fixed(o,v,10)}
        let out=[varying(o,50),fixed(o,v,50)];
        o.x=11;v.y=-2;out.push(varying(o,16),fixed(o,v,16));
        Object.defineProperty(v,"x",{get(){return ++hits}});
        out.push(fixed(o,v,8),hits);
        Object.defineProperty(o,"x",{get(){return ++hits}});
        out.push(varying(o,8),hits);
        o.plus=function(i){hits++;return i-7};
        out.push(varying(o,8),hits);
        let next={plus,x:5}, current={x:0,plus};
        Object.defineProperty(current,"x",{get(){current=next;return 4}});
        function replace(n) {
            let sum=0;
            for(let i=0;i<n;i++) sum+=current.plus(i);
            return sum;
        }
        out.push(replace(8));
        out.join("|")
    "#,
    );
}

#[test]
fn constant_remainders_preserve_signed_zero_and_side_exits() {
    check(
        r#"
        function trace(x,n) {
            let a=0,b=0,c=0,d=0,e=0;
            for(let i=0;i<n;i++) {
                a+=x%3; b+=x%65536; c+=x%2147483647;
                d+=x%1; e+=x%65537;
                x=(x+7919)&2147483647;
            }
            return [a,b,c,d,e].join("/");
        }
        function constant(x) {
            let v=0;
            for(let i=0;i<90;i++) v=x%127;
            return 1/v;
        }
        function dynamic(x,y) {
            let v=0;
            for(let i=0;i<90;i++) v=x%y;
            return 1/v;
        }
        let values=[];
        for(let x of [0,-0,1,126,127,128,255,65535,65537,2147483646,2147483647,
                      -127,0.75,2147483648,NaN,Infinity,-Infinity]) {
            values.push(trace(x,71),constant(x),dynamic(x,127),dynamic(x,0));
        }
        values.join(",")
    "#,
    );
}

#[test]
fn wide_local_loops_keep_high_registers_and_exact_exits() {
    check(
        r#"
        function step(n, a,b,c,d,e,f,g,h,j,k,l,m) {
            for (var i=0; i<n; ++i) {
                a+=b; b-=c; c*=d; d/=e; e+=f; f-=g;
                g*=h; h+=j; j-=k; k+=l; l*=m; m+=0.125;
            }
            return [i,a,b,c,d,e,f,g,h,j,k,l,m,1/c];
        }
        function combine(n,a,b,c) {
            for (var i=0; i<n; ++i) {
                a=(a+b)|0;
                b^=c<<37;
                c=(c+(a>>>3))|0;
            }
            return [i,a,b,c];
        }
        function bail(n,a,b,c,d,e,f) {
            for (var i=0; i<n; ++i) {
                a+=b*0.25; b-=c; c+=d; d+=e; e+=f;
                f+=a+(b^d); d*=100000;
            }
            return [i,a,b,c,d,e,f];
        }
        let count=0, limit={valueOf(){count++;return 5}};
        let out=[step(limit,1,2,-0,4,5,6,7,8,9,10,11,12),count];
        for (let x of [0,-0,1.5,NaN,Infinity,-2147483648,2147483647,2**64]) {
            out.push(step(11,x,2,-0,4,5,6,7,8,9,10,11,12),
                combine(211,x,2147483647,-9),bail(13,x,2,3,4,5,6));
        }
        out.join('|')
    "#,
    );
}

#[test]
fn literal_shifts_preserve_unsigned_results_and_mask_the_count() {
    check(
        r#"
        function rotate(n,x) {
            for (var i=0; i<n; i++) {
                x=((x<<37)|(x>>>27))^0;
                x^=x>>35;
            }
            return x;
        }
        function unsigned(n,x) {
            for (var i=0; i<n; i++) x=(x-2)>>>32;
            return x;
        }
        const out=[];
        for (const x of [-1,0,9,2147483647,-2147483648,1.5,-0,NaN]) {
            out.push(rotate(21,x),unsigned(8,x));
        }
        out.join(',')
    "#,
    );
}

#[test]
fn float_stencils_keep_lane_order_bounds_and_aliases() {
    check(
        r#"
    function sweep(a,b,n,first) {
        var i=first;
        for(;i<n-1;i++) b[i]=a[i]+0.125*(a[i-1]+a[i+1]-2*a[i]);
        return i;
    }
    function map(a,b,n) {
        var i=0;
        for(;i<n;i++) b[i]=a[i]*2+a[i]*2;
        return i;
    }
    var out=[];
    for (var n=0;n<21;n++) {
        var a=new Float64Array(24);
        for(var j=0;j<a.length;j++) a[j]=j*j+0.125;
        var b=new Float64Array(24);
        out.push(sweep(a,b,n,1),b.join(),sweep(a,a,n,1),a.join());
        var shifted=a.subarray(1);
        out.push(sweep(a,shifted,n,1),a.join(),sweep(shifted,a,n,1),a.join());
        out.push(map(a,b,n),b.join());
    }
    var x=new Float64Array([1,2,3,4,5,6]);
    var y=new Float64Array(8);
    out.push(sweep(x,y,8,1),y.join(),sweep(x,y,5.25,-1),y.join());
    out.push(sweep(x,y,6,0.5),sweep(x,y,NaN,1),sweep(x,y,6,1),y.join());
    var z=new Int32Array([3,5,7,9,10,12,17]);
    out.push(sweep(z,z,7,1),z.join(),map(x,z,7),z.join());
    var f=new Float64Array([1,-0,NaN,Infinity,-Infinity,3]);
    out.push(map(f,y,6),y.join(),Object.is(y[1],-0));
    out.join("|");
    "#,
    );
}

#[test]
fn staged_record_updates_preserve_aliases_accessors_and_failures() {
    check(
        r#"
    function move(a,b,t) {
        var d=a.x-b.x, r=(a.v+b.v)/2;
        a.x+=r*t;
        a.h-=d*d/(100+b.k);
    }
    function integrate(a,t) {
        var drag=(a.m.d+a.k)*t;
        a.v-=drag*a.v;
        a.x+=a.v*t;
        if(a.x>12) a.x=12;
    }
    function alias(a,b,t) {a.x+=a.v*t; a.h-=b.x*t;}
    var a={x:2,v:3,h:10,k:0.1,m:{d:0.2}}, b={x:-1,v:4,h:0,k:0.5,m:{d:0}};
    var out=[];
    for(var i=0;i<60;i++) {
        move(a,b,0.25); integrate(a,0.5); alias(a,a,0.0625);
        out.push(a.x,a.h,a.v);
    }
    move(a,a,0.5); out.push(a.x,a.h);
    Object.defineProperty(a,"h",{writable:false});
    move(a,b,1);out.push(a.x,a.h);
    Object.defineProperty(b,"k",{get(){out.push("read",a.x);throw 7;}});
    try { move(a,b,1); } catch(e) {out.push(e,a.x);}
    Object.defineProperty(a.m,"d",{get(){out.push("nested");return 0.125;}});
    integrate(a,0.25);out.push(a.x,a.v);
    integrate(a,NaN);out.push(a.x,a.v);
    out.join("|");
    "#,
    );
}

#[test]
fn indirect_word_stores_preserve_byte_aliases_and_remainders() {
    check(
        r#"
    function mix(words, bytes, n, state) {
        for(var i=0;i<n;++i) {
            state=(1664525*state+1013904223)>>>0;
            var key=state%n;
            words[key]=words[i]^state;
            bytes[i*4+(state>>>30)]^=state>>>16;
        }
        return [i,state,key,words.join(),bytes.join()].join('|');
    }
    var log=[];
    for (var T of [Int32Array,Uint32Array,Float32Array]) {
        var b=new ArrayBuffer(300),w=new T(b,4,71),bytes=new Uint8Array(b,3);
        for (var n of [0,1,2,17,64,71,81,3.5]) {
            for (var seed of [0,-5,2**32-1,2**44]) {
                log.push(mix(w,bytes,n,seed));
            }
        }
    }
    log.join(';')
    "#,
    );
}

#[test]
fn packed_integer_maps_handle_offsets_overlap_and_scalar_tails() {
    check(
        r#"
    function map(a,b,i,n) {
        for (;i<n;++i) b[i]=((a[i]+32768)^i)-19;
        return i;
    }
    var log=[];
    for (var T of [Uint8Array,Int8Array,Uint16Array,Int16Array,Uint32Array,Int32Array]) {
        var a=new T(67);
        for(var i=0;i<a.length;i++)a[i]=i*123456-918273;
        for(var b of [new T(67),a,a.subarray(1),a.subarray(2)]) {
            for (var n of [1,4,8,16,17,32,63,64,65,66,68]) {
                log.push(map(a,b,1,n),b.join());
            }
        }
    }
    log.join(';')
    "#,
    );
}

#[test]
fn conditional_sweeps_check_bounds_shifts_aliases_and_replaced_callees() {
    let source = r#"
    var a=new Float64Array(39), b=new Float64Array(39);
    function mag(x){if(x<0)return 0-x;return x;}
    function sweep(n){
        var i=1;
        while(true){
            var x=a[i],l=x-a[i-1],r=a[i+1]-x,s=r;
            if(mag(l)<mag(r))s=l;
            if(l*r<=0)s=0;
            b[i]=x+(r-l)*0.125-s;
            i=(i+1)|0;
            if(i>=n)break;
        }
    }
    var d=new Int32Array(39),e=new Int32Array(39),p=new Uint8Array(39);
    function shift(n){
        var i=1;
        while(true){
            var x=d[i], l=(d[i-1]-x)|0,r=(d[i+1]-x)|0;
            var z=(x+(l>>p[i])+(r>>p[i+1]))|0;
            if(z<0)z=0;
            if(z>65535)z=65535;
            e[i]=z;
            i=(i+1)|0;
            if(i>=n)break;
        }
    }
    var log=[];
    for(var i=0;i<a.length;i++){
        a[i]=i*i%23-3;
        p[i]=i*37;
        d[i]=(i*999999999)|0;
    }
    for(var j=0;j<180;++j){sweep(38);shift(38);}
    a[6]=-0; a[31]=NaN; a[16]=Infinity;
    for(var n of [38,37,35,3,2,40,9.5]) {
        sweep(n);shift(n);
        log.push(b.join(),e.join());
    }
    b=a.subarray(1);e=d.subarray(1);
    sweep(37);shift(37);
    log.push(a.join(),d.join());
    var count=0;
    mag=function(x){ count++;return -x; };
    sweep(37);
    log.push(count,a.join());
    log.join(';')
    "#;
    let run = |tier| {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(8);
        match engine.eval(source, false).unwrap() {
            Completion::Value(v) => v,
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    };
    assert_eq!(run(Tier::Jit), run(Tier::Interp));
}
