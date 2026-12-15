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
