use super::*;
use crate::{Completion, Engine};

fn engine() -> Engine {
    let mut engine = Engine::new();
    engine.set_tier(crate::bytecode::Tier::Jit);
    engine.set_tier_threshold(0);
    engine
}
fn eval(e: &mut Engine, s: &str) -> String {
    match e.eval(s, false).unwrap() {
        Completion::Value(x) => x,
        Completion::Throw { name, message } => panic!("{name}: {message}"),
    }
}
fn hits(e: &Engine, name: &str) -> u32 {
    let Value::Obj(f) = global(&e.interp, name, false).unwrap() else {
        panic!()
    };
    let c = code(&e.interp, &f).unwrap();
    let count = c.regions.borrow().iter().map(|s| s.hits).sum();
    count
}

#[test]
fn recursive_records_execute_every_call_and_revalidate_inputs() {
    let mut e = engine();
    assert_eq!(
        eval(
            &mut e,
            r#"
        var visits=0;
        function Link(head,tail){this.head=head;this.tail=tail}
        function cloneList(x){
            ++visits;
            if(!(x instanceof Link)) return null;
            return new Link(x.head,cloneList(x.tail));
        }
        function sum(x){
            var total=0;
            while(x!==null){total=total+x.head;x=x.tail}
            return total;
        }
        function compute(x){return sum(cloneList(x))}
        var root=new Link(4,new Link(6,null)), result=0;
        for(var j=0;j<60;j++)result+=compute(root);
        root.tail.head=7;
        [result,compute(root),visits].join("/")
    "#
        ),
        "600/11/183"
    );
    let n = hits(&e, "compute");
    assert!(n >= 40, "expected repeated native execution, got {n}");
    assert_eq!(
        eval(
            &mut e,
            r#"
        var reads=0;
        Object.defineProperty(root, "head",{get:function(){++reads;return 9}});
        [compute(root),visits,reads].join("/")
    "#
        ),
        "16/186/1"
    );
    assert_eq!(hits(&e, "compute"), n);
    assert_eq!(
        eval(
            &mut e,
            r#"
        root=new Link(1,null);
        var old=sum;
        sum=function(x){return old(x)+20};
        [compute(root),visits].join("/")
    "#
        ),
        "21/188"
    );
    assert_eq!(hits(&e, "compute"), n);
}

#[test]
fn escaping_records_and_failed_arithmetic_replay_once() {
    let mut e = engine();
    assert_eq!(
        eval(
            &mut e,
            r#"
        var calls=0, escaped=null;
        function Entry(value,next){this.value=value;this.next=next}
        function wrap(x){++calls;return new Entry(x,null)}
        function read(node){
            if(node.value===0)escaped=node;
            return node.value+1;
        }
        function calc(x){return read(wrap(x))}
        for(var j=1;j<50;j++)calc(j);
        [calls,calc(0),escaped.value,calls].join("/")
    "#
        ),
        "49/1/0/50"
    );
    let n = hits(&e, "calc");
    assert!(n > 30);
    assert_eq!(
        eval(
            &mut e,
            r#"
        escaped=null;
        var big=calc(268435456);
        var sets=0;
        Object.defineProperty(Entry.prototype,"value",{set:function(x){++sets},get:function(){return 12}});
        [big,calc(1),sets,calls].join("/")
    "#
        ),
        "268435457/13/1/52"
    );
    assert_eq!(hits(&e, "calc"), n);
}

#[test]
fn private_arrays_nested_captures_and_fresh_identity() {
    let mut e = engine();
    assert_eq!(
        eval(
            &mut e,
            r#"
        function Cell(x,y){this.x=x;this.y=y}
        function useFactory(f,x){return f(x)}
        function consume(a){return a[0]===a[1] ? -1 : a[0].x+a[1].y}
        function trial(x){
            var make=useFactory(function(a){
                var inc=function(b){return new Cell(a,b)};
                return inc;
            },x);
            var a=new Array(2);
            a[0]=make(x);
            a[1]=make(x);
            return consume(a)
        }
        var total=0;
        for(var j=0;j<60;j++)total+=trial(j);
        total
    "#
        ),
        "3540"
    );
    assert!(hits(&e, "trial") > 40);
    assert_eq!(
        eval(
            &mut e,
            r#"
        var traps=0;
        Object.defineProperty(Array.prototype,"0",{set:function(){++traps},get:function(){return new Cell(40,0)}});
        var answer=trial(2);
        answer*100+traps
    "#
        ),
        "4201"
    );
}
