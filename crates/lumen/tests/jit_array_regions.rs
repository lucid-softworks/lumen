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
fn overlapping_streams_and_live_bounds() {
    compare(
        r#"
        let n = 200, a = [];
        for (let i=0; i<256; i++) a.push(i);
        function blend(x,y) {
            let i=0, k=0, s=0;
            for (; i<n; i++) {
                s = y[++k]*0.5 + x[i]*0.25;
                x[i+1] = s;
            }
            return [i,k,s,x[5],x[100]].join(',');
        }
        function sum(x) {
            let total=0;
            for(let i=0;i<x.length;i++) total+=x[i];
            return total;
        }
        let first=blend(a,a);
        n=125;
        [first, blend(a,a), sum(a), Object.getOwnPropertyDescriptor(a,"100").value].join('/');
    "#,
    );
}

#[test]
fn decline_before_any_store_and_preserve_special_values() {
    compare(
        r#"
        function add(a,b,n) {
            for(let i=0;i<=n;i++) a[i]+=b[i]*2;
        }
        let a=[], b=[], hits=0;
        for(let i=0;i<128;i++) { a.push(-0); b.push(-0); }
        b[19]=NaN;
        add(a,b,127);
        let result=[1/a[5],Number.isNaN(a[19])];
        Object.defineProperty(b,45,{get(){hits++;return 3;}});
        delete b[81];
        add(a,b,130);
        let t=new Float64Array(128);
        add(t,b,127);
        [result,hits,a[45],a[81],a.length,t[45],t[81]].join('/');
    "#,
    );
}

#[test]
fn live_numeric_writes_coercion_and_redefinition() {
    compare(
        r#"
        globalThis.counter=0;
        function count(n) {
            let s=0;
            for(let i=0;i<n;i++) {
                s+=counter++ + ++counter + counter-- + --counter;
                counter = counter + 1;
            }
            return s;
        }
        let r=[count(100),counter];
        counter='21';
        r.push(count(3),counter);
        let value=6,hits=0;
        Object.defineProperty(globalThis,'counter',{
            get(){hits++;return value;},set(x){value=x;}
        });
        r.push(count(4),value,hits);
        function make(x) { return function() { x++; return --x + x++; }; }
        let f=make(1), g=make(50);
        for(let i=0;i<50;i++) r.push(f(),g());
        const fixed=2;
        function fail(){fixed++;}
        for(let i=0;i<3;i++) try {fail();} catch(e){r.push(e.name);}
        r.join(',');
    "#,
    );
}

#[test]
fn later_guard_miss_cannot_repeat_earlier_effects() {
    compare(
        r#"
        function copy(a,b,n) {
            for (let i=0;i<n;i++) {
                a[i] += 1;
                b[i] = a[i]*2;
            }
        }
        let a=[], b=[];
        for(let i=0;i<128;i++) {a.push(i); b.push(i);}
        copy(a,b,128);
        b.length=40;
        copy(a,b,128);
        Object.defineProperty(b,57,{value:100,writable:false});
        copy(a,b,128);
        let writes=0;
        let proxy=new Proxy(b,{set(o,k,v){writes++;return Reflect.set(o,k,v);}});
        copy(a,proxy,128);
        [a.join(','),b.join(','),writes].join('/');
    "#,
    );
}

#[test]
fn changing_limit_and_dynamic_coercion_use_normal_execution() {
    compare(
        r#"
        function run(x,n) {
            let s=0;
            for(let i=0;i<n;i++) {
                s+=x[i];
                n=n-1;
            }
            return s;
        }
        function read(x,n) {
            let s=0;
            for(let i=0;i<n;i++) s+=x[i];
            return s;
        }
        let a=[], hits=0;
        for(let i=0;i<100;i++) a.push(i);
        let n={ valueOf(){hits++;return 100;} };
        [run(a,100),read(a,100),read(a,n),hits].join('/');
    "#,
    );
}
