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
fn sliced_records_use_live_values_and_preserve_iteration_order() {
    let source = r#"
        const input = Array.from({length: 37}, (_, i) => i - 12);
        function total(k) {
            const copy = input.slice();
            copy[8] = {weight: k};
            copy[2] = k + 0.125;
            copy[6] = {weight: 9007199254740992};
            let sum = 0;
            for (const v of copy) sum += typeof v === "number" ? v : v.weight;
            return sum;
        }
        function drive() {
            let log = [];
            for (let j = 0; j < 30; j++) {
                input[9] = j * 11;
                log.push(total(j));
            }
            return log.join();
        }
        drive()
    "#;
    assert_eq!(eval(source, Tier::Interp), eval(source, Tier::Jit));
    assert!(HITS.get() > 0);
}

#[test]
fn sliced_records_recheck_copy_and_iterator_after_warmup() {
    let source = r#"
        const input = Array.from({length: 12}, (_, i) => i);
        function total(k) {
            const a = input.slice();
            a[0] = k + 0.5;
            a[1] = {price: k};
            let n = 0;
            for (const x of a) n += typeof x === "number" ? x : x.price;
            return n;
        }
        function drive() {
            let log = [];
            for (let j = 0; j < 24; j++) log.push(total(j));
            log.push(total(2.25));
            input.constructor = {get [Symbol.species]() { log.push("species"); return Array }};
            log.push(total(1));
            delete input.constructor;
            const original = Array.prototype[Symbol.iterator];
            Array.prototype[Symbol.iterator] = function*() { yield this[1]; yield 45 };
            log.push(total(2));
            Array.prototype[Symbol.iterator] = original;
            Object.defineProperty(input, 0, {get() { log.push("read"); return 3 }});
            log.push(total(3));
            input.slice = () => [1, 2, {price: 100}];
            log.push(total(4));
            return log.join();
        }
        drive()
    "#;
    assert_eq!(eval(source, Tier::Interp), eval(source, Tier::Jit));
    assert!(HITS.get() > 0);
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
fn private_copies_lower_independent_producers_and_consumers() {
    for body in [
        "const v = data.slice(); let product = t; for (let x of v) product *= x; return product",
        "const v = [...data]; v[3] = t * 2; v[3] = 1 - t; let left = 20; for (let j = 0; j < v.length; ++j) left -= v[j]; return left",
        "const v = data.slice(); v[2] = t / 3; return v.reduce((h, n) => (h * 5 + n) % 23, t)",
        "const v = [...data]; v[1] = {cost: t, count: 3}; return v.reduce((a, x) => a + ('object' === typeof x ? x.cost * x.count : x * 2), 7)",
        "const v = data.slice(); v[3] = {w: t + 1}; let a = t; for (const x of v) a = a * 2 - (typeof x !== 'object' ? x : x.w); return a",
        "const v = data.slice(); v[2] = 'skip'; let a = 1; for (const x of v) a += typeof x === 'string' ? 0 : x; return a",
    ] {
        let source = format!(r#"
            const data = Array.from({{length: 11}}, (_, i) => i+1);
            function calculate(t) {{ {body} }}
            function drive() {{
                let out = [];
                for(let i = 1; i <= 32; ++i) {{
                    data[4] = i;
                    out.push(calculate(i / 4));
                }}
                return out.join();
            }}
            drive()
        "#);
        assert_eq!(eval(&source, Tier::Interp), eval(&source, Tier::Jit), "{body}");
        assert!(HITS.get() > 0, "missed {body}");
    }
}

#[test]
fn private_copy_rejects_observable_stores_and_escapes() {
    for stores in [
        "v[1] = bump(); v[1] = 0",
        "v[1] = { get w() { return bump() } }",
        "v[2] = {w:t, extra:bump()}",
        "escaped = v; v[1] = t",
        "v[1] = {other:t}",
        "v[1] = t; v[4] = 3",
    ] {
        let source = format!(
            r#"
            const data = Array.from({{length:4}}, (_,i) => i);
            let hits = 0, escaped = [];
            function bump() {{return ++hits}}
            function calculate(t) {{
                const v = data.slice();
                {stores};
                let n = 0;
                for(const x of v) n += typeof x === 'object' ? x.w : x;
                return n;
            }}
            function drive() {{
                let out = [];
                for(let i = 0; i < 24; i++) out.push(calculate(i));
                return out.join() + ':' + hits + ':' + escaped.join();
            }}
            drive()
        "#
        );
        assert_eq!(
            eval(&source, Tier::Interp),
            eval(&source, Tier::Jit),
            "{stores}"
        );
        assert_eq!(HITS.get(), 0, "{stores}");
    }
}
