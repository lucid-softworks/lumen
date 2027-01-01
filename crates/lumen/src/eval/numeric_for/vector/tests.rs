use crate::{bytecode::Tier, Completion, Engine};

fn check(source: &str, expected_hits: usize) {
    let eval = |tier| {
        let mut e = Engine::new();
        e.set_tier(tier);
        super::HITS.set(0);
        match e.eval(source, false).unwrap() {
            Completion::Value(s) => s,
            Completion::Throw { name, message } => panic!("{name}: {message}"),
        }
    };
    assert_eq!(eval(Tier::Interp), eval(Tier::Jit), "{source}");
    assert_eq!(super::HITS.get(), expected_hits, "{source}");
}

#[test]
fn independent_columns_and_ordered_updates() {
    // Direct eval keeps the enclosing function on the tree walker, where
    // the numeric loop optimizer can also handle uncaptured counters.
    for body in [
        "for(const x of samples) bits ^= x; total -= bits;",
        "const scaled = samples.map(n=>n*factor-k); for(const x of scaled)total -= x;",
        "const rows = samples.map(x=>({x,stats:{avg:(x+factor)/k}}));
         for(const r of rows)total+=r.stats.avg; for(const r of rows)bits|=r.x;",
        "const pair = samples.map(a=>({a,b:factor-a})); const products=pair.map(p=>p.a*p.b);
         for(let product of products)total+=product; bits+=products.length;",
        "const snapshot = samples.map(x=>({before:total})); total=3;
         for(const r of snapshot)total-=r.before;",
        "for(const x of samples.map(v=>1e20+v-1e20)) total+=x;",
    ] {
        check(
            &format!(
                r#"
            function calculate(samples,factor,limit){{
                eval('');
                let total=1.25,bits=0;
                for(let k=limit;k>0;--k){{{body}}}
                return [total,bits].join();
            }}
            calculate(Array.from({{length:37}},(_,i)=>i/4-3),2.75,5)
        "#
            ),
            1,
        );
    }
}

#[test]
fn reevaluate_guards_and_restart_before_any_writes() {
    check(
        r#"
        const a=Array.from({length:43},(_,i)=>i+1);
        let log=[];
        function f(input,bias) {
            let t=1;
            for(let j=0;j<3;j++){
                t*=2;
                const rows=input.map(x=>({value:x-bias+j}));
                for(const row of rows)t+=row.value;
            }
            return t;
        }
        log.push(f(a,0.25)); a[0]=100.75; log.push(f(a,9));
        const iter=Array.prototype[Symbol.iterator];
        Array.prototype[Symbol.iterator]=function*(){yield {value:7}};
        log.push(f(a,3)); Array.prototype[Symbol.iterator]=iter;
        a.constructor={get [Symbol.species](){log.push('species');return Array}};
        log.push(f(a,1)); delete a.constructor;
        Object.defineProperty(a,1,{get(){log.push('get');return -1}});
        log.push(f(a,2)); a.map=cb=>[cb(2)]; log.push(f(a,3));
        log.join()
    "#,
        2,
    );
}

#[test]
fn observable_or_escaping_values_are_not_virtualized() {
    for body in [
        "const m=a.map(x=>({v:x+k,other:++calls}));for(const r of m)s+=r.v;",
        "const m=a.map(x=>({get v(){return x+ ++calls}}));for(const r of m)s+=r.v;",
        "const m=a.map(x=>({x}));saved=m;for(const r of m)s+=r.x;",
        "const m=a.map(x=>({x})); s+=m; ",
        "const m=a.map(x=>x); for(const m of m)s+=m;",
        "const s=42; for(const x of a)s+=x;",
        "const m=a.map(x=>x+later); const later=2;for(const x of m)s+=x;",
        "const m=a.map(x=>x);for(const x of m)s+=x;calls++;",
    ] {
        check(
            &format!(
                r#"
            const a=Array.from({{length:11}},(_,i)=>i);
            function f(){{
                eval('');
                let s=0,calls=0,saved;
                try{{for(let k=0;k<3;k++){{{body}}}}}catch(e){{return e.name+':'+s}}
                return [s,calls,saved?.length].join();
            }}
            f()
        "#
            ),
            0,
        );
    }
}

#[test]
fn computed_bounds_and_multiple_consumers() {
    check(
        r#"
        function stats(values, n) {
            let sum=0, squares=0;
            for(let k=1; n+3>=k; ++k) {
                const points=values.map(x=>({y:x-k}));
                const products=points.map(p=>p.y*p.y);
                for(const p of points)sum+=p.y;
                for(const y of products)squares+=y;
                n-=1;
            }
            return [sum,squares,n].join();
        }
        stats(Array.from({length:53},(_,i)=>i*0.125),6)
    "#,
        1,
    );
}
