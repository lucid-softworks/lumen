use super::*;
use crate::{bytecode::Tier, Completion, Engine};

thread_local! {
    pub(super) static HITS:std::cell::Cell<usize>=const{std::cell::Cell::new(0)};
}

fn eval(engine: &mut Engine, source: &str) -> String {
    match engine
        .eval(source, false)
        .unwrap_or_else(|e| panic!("{}", e.message))
    {
        Completion::Value(value) => value,
        Completion::Throw { name, message } => panic!("{name}: {message}"),
    }
}

fn compare(source: &str, after_gc: &str) {
    let run = |tier| {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        let before = eval(&mut engine, source);
        engine.interp.gc_collect();
        (before, eval(&mut engine, after_gc))
    };
    let expected = run(Tier::Interp);
    HITS.set(0);
    assert_eq!(run(Tier::Jit), expected);
    assert!(HITS.get() > 0, "expected native reduction");
}

#[test]
fn shared_prefix_observes_rebinding_and_coercion() {
    compare(
        r#"
        let input=Array.from({length:57},(_,i)=>i-27);
        function fold(k){
            let total=k;
            const push=x=>{total+=x;};
            const get=()=>total;
            let out=17;
            for(let j=0;j<53;++j){push(input[j]^k);out+=get();}
            return out;
        }
        function repeat(k){let last;for(let j=0;j<70;j++)last=fold(k);return last;}
        let a=repeat(-123);
        input[0]=-2147483648;
        input[52]=2147483647;
        [a,repeat(2147483647),repeat(-2147483648),repeat(.25)].join("|")
    "#,
        r#"
        let hits=0;
        input=Array.from({length:57},(_,i)=>i);
        let a2=repeat(-1);
        Object.defineProperty(input,7,{get(){return ++hits;}});
        [a2,repeat(3),hits].join("|")
    "#,
    );
}

#[test]
fn dynamic_capture_handles_tails_and_missing_indices() {
    compare(
        r#"
        let src=Array.from({length:91},(_,i)=>i);
        function reduce(v){
            const z=src[v&31];
            const n=11+(src[z]&15);
            const transform=x=>(x^z)+v;
            let s=3;
            for(let j=0;j<n;j++) s+=transform(src[j]);
            return s;
        }
        function repeat(){let a=0;for(let k=0;k<95;k++)a+=reduce(k);return a;}
        repeat()
    "#,
        r#"
        src[4]=12; src[2]=-5;
        let a2=repeat();
        delete src[7];
        [a2,repeat()].join("|")
    "#,
    );
}

#[test]
fn different_dispatch_tables_and_integer_extremes() {
    compare(
        r#"
        const input=Array.from({length:99},(_,i)=>i-48);
        function select(v){
            const table=[p=>p*v,p=>p-v];
            let result=9;
            for(let i=0;i<93;++i){
                const fn=table[input[i]&1];
                result+=fn(i);
            }
            return result;
        }
        function repeat(v){let a;for(let k=0;k<80;k++)a=select(v);return a;}
        [repeat(-2147483648),repeat(2147483647)].join("|")
    "#,
        r#"
        input[3]=91; input[4]=1;
        [repeat(42),repeat(-0),repeat(1.5)].join("|")
    "#,
    );
}

#[test]
fn retained_arrows_survive_gc_and_keep_distinct_snapshots() {
    compare(
        r#"
        const src=Array.from({length:47},(_,i)=>i-15);
        const saved=[];
        let make=function(v){return p=>v*(p+3);};
        function fold(y){
            for(let i=0;i<13;i++)saved[i]=make(src[i]-y);
            let n=7;
            for(let k=0;k<51;k++)n+=saved[k%13](k);
            return n;
        }
        function repeat(x){let a;for(let n=0;n<80;++n)a=fold(x);return a;}
        repeat(12)
    "#,
        r#"
        let f=saved[3], old=saved.slice();
        const a=[f===saved[3],f!==saved[4],f.name,f.length,f(10),old[3]===f];
        f.extra=11;
        src[3]=33;
        a.push(repeat(17),saved[3]!==f,saved[3].extra,f(10),saved[3](10));
        let writes=0;
        Object.defineProperty(saved,1,{configurable:true,get(){return f;},set(){writes++;}});
        a.push(repeat(4),writes);
        make=v=>p=>v+p+5;
        a.push(repeat(-9),writes);
        a.join("|")
    "#,
    );
}

#[test]
fn decline_loop_carried_reads_and_effects() {
    for expr in [
        "value ^ state",
        "state + value",
        "effect(value)",
        "value + outer",
    ] {
        let src = format!(
            "function f(k){{
            let state=k;
            const push=value=>{{state+={expr};}};
            const read=()=>state;
            let out=0;
            for(let i=0;i<41;i++){{push(input[i]);out+=read();}}
            return out;
        }}"
        );
        let script =
            crate::parser::parse_script(&src, false).unwrap_or_else(|e| panic!("{}", e.message));
        let Stmt::FuncDecl(f) = &script[0] else {
            panic!()
        };
        if let Some(c) = crate::bytecode::compile(f) {
            assert!(c.closure_loop().is_none(), "{expr}");
        }
    }
}
