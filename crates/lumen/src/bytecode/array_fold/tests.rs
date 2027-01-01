use crate::{bytecode::Tier, Completion, Engine};

thread_local! {pub(super) static HITS: std::cell::Cell<usize> = const {std::cell::Cell::new(0)};}

fn eval(source: &str, tier: Tier) -> String {
    let mut engine = Engine::new();
    engine.set_tier(tier);
    engine.set_tier_threshold(0);
    HITS.set(0);
    match engine
        .eval(source, false)
        .unwrap_or_else(|e| panic!("{}", e.message))
    {
        Completion::Value(v) => v,
        Completion::Throw { name, message } => panic!("{name}: {message}"),
    }
}

#[test]
fn private_arrays_match_interpreter() {
    for body in [
        "return input.map(t=>t+n).filter(t=>t%7===0).reduce((a,b)=>a+b,4)",
        "return input.map(t=>t*5+n).filter(t=>t%9!==0).reduce((a,b)=>a+b,n)",
        "function f(v){return n+4*v} return input.filter(v=>f(v)%7!==0).map(f).reduceRight((a,b)=>b+a,n)",
        "const a=[]; for(const t of input)a.push(t+n); let z=7; while(a.length)z+=a.pop();return z",
        "const a=[]; for(const t of input)a.push(t*5-n); let z=n; while(a.length)z=(z*13+a.pop())|0;return z",
        "const a=[]; for(let j=0;j<input.length;j++) a.push(5*input[j]-n); let z=n; for(let j=a.length;j>0;j--){const t=a.pop();z=(t+13*z)|0}return z",
        "const a=input.map(x=>x^n).sort((x,y)=>x-y);return a[1]+a[9]",
        "const a=input.map(x=>(x*n)%11);a.sort((x,y)=>y-x);let z=n;for(const t of a)z=(z*13+t)|0;return z",
        "const a=[];for(const t of input)a.push((t*n)%11);function cmp(x,y){if(x===y)return 0;return x<y?1:-1} a.sort(cmp);return a.reduce((z,t)=>(z*13+t)|0,n)",
    ]{
        let source=format!(r#"
            const input=Array.from({{length:49}},(_,i)=>i*19-431);
            function compute(n){{{body}}}
            function drive(){{let out=[];for(let i=-8;i<12;i++){{
                input[3]=i; out.push(compute(i));
            }}return out.join()}}
            drive()
        "#);
        assert_eq!(eval(&source,Tier::Interp),eval(&source,Tier::Jit),"{body}");
        assert!(HITS.get()>0,"missed {body}");
    }
}

#[test]
fn observable_changes_after_warmup() {
    let source = r#"
        const input=Array.from({length:43},(_,i)=>i);
        function map(n){return input.map(x=>x+n).reduce((a,b)=>a+b,3)}
        function stack(n){const a=[];for(const x of input)a.push(x-n);let z=n;while(a.length)z+=a.pop();return z}
        function drive(n){return map(n)+":"+stack(n)}
        let log=[];
        for(let j=0;j<25;j++)log.push(drive(j));
        log.push(drive(0.5));
        input.constructor={get [Symbol.species](){log.push("species");return Array}};
        log.push(drive(1));
        input[Symbol.iterator]=function*(){log.push("iterator");yield 14};
        log.push(drive(2));
        Object.defineProperty(input,1,{get(){log.push("get");delete input[2];return 9}});
        log.push(drive(3));
        input.map=cb=>[cb(10)];
        log.push(drive(4));
        log.join("|")
    "#;
    assert_eq!(eval(source, Tier::Interp), eval(source, Tier::Jit));
    assert!(HITS.get() > 0);
}

#[test]
fn dense_sum_preserves_order_and_restarts_before_observable_reads() {
    let source = r#"
        const sum = (a, b) => a + b;
        const fold = a => a.reduce(sum, 0);
        const log = [];
        const a = [1e20, 1, -1e20, 1, 2, 3, 4, 5];
        log.push(fold(a), Object.is(Array(8).fill(-0).reduce(sum, -0), -0));
        Object.defineProperty(a, 6, {get() { log.push('get'); a[7] = 'x'; return 4; }});
        log.push(fold(a));
        const b = Array(8).fill(1);
        delete b[4];
        const proto = Object.create(Array.prototype);
        proto[4] = 2;
        Object.setPrototypeOf(b, proto);
        log.push(fold(b));
        log.push(fold([1,2,3,4,5,6,7,{valueOf(){ log.push('convert'); return 8; }}]));
        log.push([1,2,3,4,5,6,7,8].reduce((a,b=1)=>a-b, 0));
        log.join(',')
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        assert_eq!(eval(source, tier), "15,true,get,10x,9,convert,36,-36");
    }
}

#[test]
fn scatter_sum_matches_interpreter_after_mutations() {
    let source = r#"
        const keys = Array.from({length: 41}, (_, i) => (i * 7) % 23);
        function sum(bias) {
            const bins = [];
            for (const k of keys) bins[k * 5] = k * 3 - bias;
            let total = bias;
            for (let j = 0; j < bins.length + 4; ++j) total += bins[j] ?? 0;
            return total;
        }
        function drive() {
            let log = "";
            for (let j = 0; j < 20; j++) {
                keys[1] = 40 + j;
                log += sum(j) + ",";
            }
            Array.prototype[1] = 23;
            log += sum(2) + ",";
            delete Array.prototype[1];
            keys[0] = -1;
            log += sum(3) + ",";
            keys[0] = 0.5;
            log += sum(4) + ",";
            keys[0] = 0;
            Object.defineProperty(keys, 1, {get() { log += "get,"; return 5; }});
            log += sum(5) + ",";
            keys[Symbol.iterator] = function*() { log += "iter,"; yield 8; };
            return log + sum(6);
        }
        drive()
    "#;
    assert_eq!(eval(source, Tier::Interp), eval(source, Tier::Jit));
    assert!(HITS.get() > 0);
}

#[test]
fn scatter_sum_reuses_lexical_counter_and_skips_holes() {
    let source = r#"
        const input = Array.from({length: 33}, (_, i) => i % 12);
        function sum(n) {
            const a = [];
            for (const i of input) a[i * 9] = i + n;
            let s = 0;
            for (let i = 0; i < a.length; i++) s += a[i] ?? 0;
            return s;
        }
        function drive() {
            let out = 0;
            for (let j = 0; j < 20; ++j) out += sum(j);
            return out;
        }
        drive()
    "#;
    assert_eq!(eval(source, Tier::Jit), "3600");
    assert!(HITS.get() > 0);
}

#[test]
fn private_slice_mutations_match_interpreter() {
    for body in [
        "a.unshift(n+j); z+=a.pop(); z+=a.splice(3,1,a.shift())[0]",
        "z+=a.push(a.shift()); z+=a[0]+a.splice(2,1,z)[0]",
        "z+=a.unshift(a.pop())+a.shift(); a.push(n+z)",
    ] {
        let source = format!(
            r#"
            const input=Array.from({{length:31}},(_,i)=>i*3);
            function compute(n){{
                const a=input.slice();
                let z=n;
                for(let j=2;j<11;j++){{{body}}}
                return z+a[5]
            }}
            function drive(){{
                let out=[];
                for(let i=0;i<25;i++){{input[8]=i;out.push(compute(i))}}
                return out.join()+":"+input.join()
            }}
            drive()
        "#
        );
        assert_eq!(
            eval(&source, Tier::Interp),
            eval(&source, Tier::Jit),
            "{body}"
        );
        assert!(HITS.get() > 0, "missed {body}");
    }
}

#[test]
fn private_slice_rechecks_methods_species_and_bounds() {
    let source = r#"
        const input=Array.from({length:19},(_,i)=>i);
        function compute(x){
            const a=input.slice();
            let sum=0;
            for(let k=0;k<4;k++){
                a.unshift(x+k);
                sum+=a.pop();
                sum+=a.splice(2,1,a.shift())[0];
            }
            return sum+a[2]
        }
        const log=[];
        function drive(x){log.push(compute(x))}
        for(let i=0;i<25;i++)drive(i);
        const original=Array.prototype.shift;
        Array.prototype.shift=function(){log.push("shift");return original.call(this)+7};
        drive(1);
        Array.prototype.shift=original;
        input.constructor={get [Symbol.species](){log.push("species");return Array}};
        drive(2);
        delete input.constructor;
        input.length=5;
        drive(3);
        Object.defineProperty(input,1,{get(){log.push("read");return 4}});
        drive(4);
        input.slice=()=>[8,9,10,11,12,13,14,15];
        drive(5);
        log.join("|")
    "#;
    assert_eq!(eval(source, Tier::Interp), eval(source, Tier::Jit));
    assert!(HITS.get() > 0);
}
