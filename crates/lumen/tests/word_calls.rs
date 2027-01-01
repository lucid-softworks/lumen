use lumen::{bytecode::Tier, Completion, Engine};

fn run(tier: Tier, src: &str) -> String {
    let mut engine = Engine::new();
    engine.set_tier(tier);
    engine.set_tier_threshold(0);
    match engine.eval(src, false).unwrap() {
        Completion::Value(v) => v,
        Completion::Throw { name, message } => panic!("{tier:?} {name} {message}"),
    }
}

#[test]
fn integer_methods_revalidate_across_edits_and_accessors() {
    let source = r#"
    function work(n, s, cutoff, hooks) {
        function add(x){return (x + this.step)|0}
        function xor(x){return x ^ this.step}
        function sub(x){return (this.step - x)|0}
        let a=[add,sub,xor,sub,xor,add,sub,add];
        let calls=0;
        a.step=2147483645;
        if(hooks===1)Object.defineProperty(a,"step",{get(){calls++;return calls&7}});
        if(hooks===2)Object.defineProperty(a,"2",{get(){calls++;return sub}});
        if(hooks===3)a[1]=new Proxy(add,{ apply(t,r,args){calls++;return Reflect.apply(t,r,args)} });
        for(let i=0;i<n;i++){
            if(i===(cutoff>>1)){a[3]=xor;a[6]=add;}
            s=a[(s+i)&7](s+i);
        }
        return [s,calls];
    }
    const result=[];
    for (let h=0;h<4;h++) for(let stop of [1,128,1729,3000,5000])
        result.push(work(2049,2147483646,stop,h));
    JSON.stringify(result)
    "#;
    assert_eq!(run(Tier::Bytecode, source), run(Tier::Jit, source));
}
