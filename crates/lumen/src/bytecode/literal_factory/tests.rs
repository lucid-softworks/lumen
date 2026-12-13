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

fn evaluate(tier: Tier, script: &str) -> String {
    let mut engine = Engine::new();
    engine.set_tier(tier);
    engine.set_tier_threshold(4);
    match engine.eval(script, false).unwrap() {
        Completion::Value(value) => value,
        Completion::Throw { name, message } => panic!("{tier:?} {name} {message}"),
    }
}

#[test]
fn distinct_subtrees_do_not_install_a_recipe() {
    let source = r#"
        function split(n,x) {
            if(n===0) return {value:x};
            return {a:split(n-1,2*x+0), b:split(n-1,2*x+1)};
        }
        function sum(t){return t.a ? sum(t.a)+sum(t.b) : t.value}
        var total=0;
        for(var i=0;i<100;i++) total+=sum(split(4,i));
        total
    "#;
    super::HITS.with(|hits| hits.set(0));
    assert_eq!(evaluate(Tier::Interp, source), evaluate(Tier::Jit, source));
    assert_eq!(super::HITS.with(|hits| hits.get()), 0);
}

#[test]
fn delayed_strings_capture_inputs_and_join_surrogates() {
    let source = r#"
        function pair(n,s) {
            if(!n) return {text:"\ud834"+s};
            return {a:pair(n-1,s), b:pair(n-1,s)};
        }
        for(var i=0;i<100;i++) pair(2,"warm");
        var old=pair(2,"\udf06"), newer=pair(2,"new");
        var long=pair(2,"z".repeat(2000));
        [newer.a.b.text, old.b.a.text==="𝌆",long.b.b.text.length].join("/")
    "#;
    super::HITS.with(|hits| hits.set(0));
    assert_eq!(evaluate(Tier::Interp, source), evaluate(Tier::Jit, source));
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    assert!(super::HITS.with(|hits| hits.get()) > 0);
}

#[test]
fn full_traversal_retires_the_lazy_program() {
    let source = r#"
        function tree(n) {
            if (!n) return {v:3};
            return {a:tree(n-1), b:tree(n-1)};
        }
        function visit(t) { return t.a ? visit(t.a)+visit(t.b) : t.v; }
        var sum=0;
        for(var i=0;i<300;i++) sum+=visit(tree(3));
        sum
    "#;
    super::HITS.with(|hits| hits.set(0));
    assert_eq!(evaluate(Tier::Jit, source), "7200");
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    assert!(super::HITS.with(|hits| (1..=32).contains(&hits.get())));
}

#[test]
fn different_argument_expressions_skip_the_entry_probe() {
    use super::Op::*;
    let mut ops = [
        LoadNameForCall(0, 0),
        LoadLocal(0),
        Const(0),
        Sub,
        CallWithThis(1, 0),
        LoadNameForCall(0, 1),
        LoadLocal(1),
        Const(1),
        Add,
        CallWithThis(1, 1),
        MakeObject(0, 2, 0),
        Return,
    ];
    assert!(!super::candidate(&ops));
    ops[8] = Sub;
    assert!(!super::candidate(&ops));
    ops[6] = LoadLocal(0);
    assert!(super::candidate(&ops));
}
