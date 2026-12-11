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
