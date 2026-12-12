//! The native cache hits and their misses must agree with a fresh interpreter.
use lumen::{bytecode::Tier, Completion, Engine};

fn compare(script: &str) {
    let run = |tier| {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(script, false).unwrap() {
            Completion::Value(value) => value,
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    };
    assert_eq!(run(Tier::Interp), run(Tier::Jit));
}

#[test]
fn local_fields_and_inlined_numbers_preserve_side_exits() {
    compare(
        r#"
        function distance(x,y) {
            const p={x:x,y:y};
            return p.x*p.x+p.y*p.y;
        }
        function arith(a,b) { return (a+b)*(a+b)-a/b; }
        function caller(n) {return distance(n,3) + arith(n,2);}
        function warm() {
            let s=0;
            for(let i=0;i<400;i++) s+=caller(i);
            return s;
        }
        let hits=0, obj={valueOf(){hits++;return 9;}};
        let r=[warm(),caller(obj),hits,caller("3"),caller(-0),caller(NaN)];
        distance=function(x,y){return x-y};
        r.push(caller(15),caller(2));
        r.join('/');
    "#,
    );
}

#[test]
fn live_property_guards_replay_getters_once_per_read() {
    compare(
        r#"
        function dot(v) {return this.x*v.x+this.y*v.y+v.x;}
        function run(o,v) {let t=0;for(let i=0;i<150;i++) t+=o.dot(v); return t;}
        let a={x:2,y:3,dot}, b={x:5,y:6}, hits=0;
        let r=[run(a,b)];
        b.x=7; r.push(a.dot(b));
        Object.defineProperty(b,"x",{get(){return ++hits;}});
        r.push(a.dot(b),hits);
        let p=new Proxy({x:7,y:2},{get(t,k){hits++;return t[k];}});
        r.push(a.dot(p),hits);
        Object.defineProperty(a,"y",{get(){throw "stop";}});
        try{a.dot(b);}catch(e){r.push(e,hits);}
        r.join(',');
    "#,
    );
}

#[test]
fn escaping_objects_identity_and_dead_coercions() {
    compare(
        r#"
        function make(x){let p={x:x,y:x+1};return p;}
        function calc(x,y){
            let unused=x*y;
            let p={x:y+1,y:y-1};
            return p.x*p.y;
        }
        let first=make(1), second=make(1), hits=0;
        first.x=4;
        for(let i=0;i<150;i++) calc(i,4);
        let v=calc({valueOf(){hits++;return 1;}},4);
        let r=[v,hits,first===second,first.x,second.x];
        try{calc(3n,4);}catch(e){r.push(e.name);}
        r.join(',');
    "#,
    );
}

#[test]
fn versions_and_last_uses_keep_distinct_values() {
    compare(
        r#"
        function f(a,b,c,d) {
            let x=a+b;
            let y=c-d;
            let z=x*y;
            x=x*x+z;
            y=z-y*y;
            return x*y+(a+b)*(c-d);
        }
        let out=[];
        for(let i=0;i<300;i++)out.push(f(i,3,4,5));
        out.join(',');
    "#,
    );
}
