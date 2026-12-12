//! Object identity, mutation and collection in pure literal factories.
use crate::{bytecode::Tier, Completion, Engine};

fn run(tier: Tier) -> Vec<String> {
    let mut engine = Engine::new();
    engine.set_tier(tier);
    engine.set_tier_threshold(0);
    let mut out = Vec::new();
    for script in [
        r#"
            function grow(n,s) {
                if(n<1) return {list:[1,2,3],text:s+"!"};
                return {a:grow(n-1,s), b:grow(n-1,s), c:n*2};
            }
            for(let i=0;i<80;i++)grow(3,"test");
            var tree=grow(3,"tree");
            "warm"
        "#,
        r#"
            var first=tree.a;
            [first===tree.a,first!==tree.b,first.b!==tree.b.a,first.b.a.list!==tree.b.a.a.list,
                Object.keys(tree),Object.getPrototypeOf(tree.a)===Object.prototype].join("/")
        "#,
        r#"
            function check(a){return a.b.a.list[1];}
            for(var k=0;k<100;k++) check(first);
            tree.a.b.a.list[1]="edit";
            tree.b.c=44;
            delete tree.a.c;
            Object.defineProperty(tree.a.a,"q",{value:55,enumerable:true});
            Object.freeze(tree.a.b);
            [check(first),JSON.stringify(tree)].join("/")
        "#,
        r#"
            var original=grow, count=0;
            grow=function(n,x){count++; return n;};
            [JSON.stringify(original(4,"x")),count].join("/")
        "#,
        r#"
            grow=original;
            var input={toString:function(){count++;return "side";}};
            var result=grow(2,input);
            result.self=result;
            [result.a.a.text,count,result.self===result].join("/")
        "#,
    ] {
        match engine.eval(script, false).unwrap() {
            Completion::Value(v) => out.push(v),
            Completion::Throw { name, message } => panic!("{tier:?} {name} {message}"),
        }
        engine.interp.gc_collect();
    }
    out
}

#[test]
fn independent_literal_children_survive_observation_mutation_and_collection() {
    super::HITS.with(|hits| hits.set(0));
    assert_eq!(run(Tier::Interp), run(Tier::Jit));
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    assert!(super::HITS.with(|hits| hits.get()) > 0);
}
