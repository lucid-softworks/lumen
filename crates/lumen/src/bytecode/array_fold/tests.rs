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
fn mapped_field_sums_match_interpreter() {
    for body in [
        "let total=n;const rows=input.map(x=>({score:x+n+x+3}));for(let r of rows)total+=r.score;return total",
        "let total=7;for(let k=0;k<5;k++){const rows=input.map(x=>({x,info:{'score':x+(n+k)}}));for(const r of rows){total+=r.info.score}}return total",
    ] {
        let source = format!(r#"
            const input=Array.from({{length:17}},(_,i)=>i-9);
            function compute(n){{{body}}}
            function drive(){{
                let log=[];
                for(let i=0;i<12;i++){{input[1]=i;log.push(compute(i))}}
                input[2]=2147483647;
                log.push(compute(-2147483648),compute(1.25));
                return log.join();
            }}
            drive()
        "#);
        assert_eq!(eval(&source,Tier::Interp),eval(&source,Tier::Jit),"{body}");
        assert!(HITS.get()>0,"missed {body}");
    }
}

#[test]
fn mapped_field_guards_are_rechecked() {
    let source = r#"
        const input=Array.from({length:12},(_,i)=>i);
        function compute(n){
            let sum=0;
            for(let j=0;j<3;j++){
                const a=input.map(x=>({key:x, nested:{amount:x+n+j}}));
                for(const item of a)sum+=item.nested.amount;
            }
            return sum;
        }
        function drive(n){return compute(n)}
        let log=[];
        for(let i=0;i<16;i++) log.push(drive(i));
        const iter=Array.prototype[Symbol.iterator];
        Array.prototype[Symbol.iterator]=function*(){yield {nested:{amount:77}}};
        log.push(drive(2));
        Array.prototype[Symbol.iterator]=iter;
        input.constructor={get [Symbol.species](){log.push("species");return Array}};
        log.push(drive(3));
        delete input.constructor;
        Object.defineProperty(input,1,{get(){log.push("read");return 9}});
        log.push(drive(4));
        input.map=cb=>[cb(99)];
        log.push(drive(5));
        log.join()
    "#;
    assert_eq!(eval(source, Tier::Interp), eval(source, Tier::Jit));
    assert!(HITS.get() > 0);
}

#[test]
fn mapped_fields_reject_observable_literals() {
    for object in [
        "{side:++calls,v:x}",
        "{get v(){calls++;return x}}",
        "{v:x,v:n}",
        "{[key()]:x,v:n}",
        "{__proto__:{v:n}}",
    ] {
        let source = format!(
            r#"
            const input=Array.from({{length:9}},(_,i)=>i);
            let calls=0;
            function key(){{calls++;return 'other'}}
            function compute(n){{
                let s=1;
                const rows=input.map(x=>({object}));
                for(const r of rows)s+=r.v;
                return s;
            }}
            function drive(){{let out=0;for(let j=0;j<12;j++)out+=compute(j);return out+":"+calls}}
            drive()
        "#
        );
        assert_eq!(
            eval(&source, Tier::Interp),
            eval(&source, Tier::Jit),
            "{object}"
        );
        assert_eq!(HITS.get(), 0, "optimized {object}");
    }
}
