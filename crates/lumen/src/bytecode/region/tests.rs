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

#[test]
fn indexed_reads_replay_holes_and_invalid_receivers_once() {
    let mut e = engine();
    assert_eq!(
        eval(
            &mut e,
            r#"
        var visits=0;
        function Box(a,b){this.a=a;this.b=b}
        function invoke(fn){return fn()}
        function select(rows,i){++visits;return rows[i].a.b+rows[0].b}
        function query(i){
            var make=invoke(function(){return function(x){return new Box(new Box(1,x),3)}});
            var rows=new Array(3);
            rows[0]=make(4);
            rows[2]=make(8);
            return select(rows,i)
        }
        for(var j=0;j<60;j++)query(2);
        query(0)
        "#
        ),
        "7"
    );
    let n = hits(&e, "query");
    assert!(n > 40, "{n}");
    assert_eq!(
        eval(
            &mut e,
            r#"
        var caught=0;
        for(var i of [1,3,-1,0.5])try{query(i)}catch(e){if(e instanceof TypeError)++caught}
        var coercions=0;
        var value=query({valueOf:function(){++coercions;return 2},toString:function(){return this.valueOf()}});
        [visits,caught,coercions,value].join("/")
        "#
        ),
        "66/4/1/11"
    );
    assert_eq!(hits(&e, "query"), n);
}

#[test]
fn forwarding_empty_scopes_keeps_distinct_mutable_captures() {
    let mut e = engine();
    assert_eq!(
        eval(
            &mut e,
            r#"
        function Pair(a,b){this.a=a;this.b=b}
        function factory(x){
            var state=new Pair(x,0);
            return function(){return function(){return function(y){state.a=state.a+y;return new Pair(state.a,y)}}}
        }
        function invoke(fn){return fn()}
        function combine(a,b,c){return a.a+b.a+c.a}
        function counter(seed){
            var open=invoke(function(){return function(x){return factory(x)}});
            var a=open(seed)()(), b=open(2)()();
            return combine(a(1),b(2),a(3))
        }
        for(var j=0;j<60;j++)counter(j);
        counter(5)
        "#
        ),
        "19"
    );
    assert!(hits(&e, "counter") > 40);
}

#[test]
fn application_regions_reach_native_code() {
    let mut e = engine();
    eval(&mut e, "var rounds = 80;");
    eval(
        &mut e,
        include_str!("../../../../../scripts/bench-js-region.js"),
    );
    for name in ["expressions", "rebase", "ledger"] {
        assert!(hits(&e, name) > 60, "expected native calls for {name}");
    }
}

#[test]
fn fixed_reads_guard_holes_bounds_and_argument_packs() {
    let mut e = engine();
    assert_eq!(
        eval(
            &mut e,
            r#"
        function Item(a,b){this.a=a;this.b=b}
        function applyFactory(f){return f()}
        function collect(){return arguments[0].a+arguments[1]+arguments.length}
        function lookup(a){return collect(a[14],a[15])}
        function lookupTrial(n){
            var make=applyFactory(function(){return function(x){return new Item(x,0)}});
            var a=new Array(n);
            if(n>=16){a[14]=make(n);a[15]=n}
            return lookup(a)
        }
        for(var j=0;j<60;j++)lookupTrial(16);
        lookupTrial(17)
        "#
        ),
        "36"
    );
    let n = hits(&e, "lookupTrial");
    assert!(n > 40, "{n}");
    assert_eq!(
        eval(
            &mut e,
            r#"
        var failures=0;
        for(var size of [14,15])try{lookupTrial(size)}catch(e){if(e instanceof TypeError)++failures}
        failures
        "#
        ),
        "2"
    );
    assert_eq!(hits(&e, "lookupTrial"), n);
}

#[test]
fn local_receiver_checks_expire_on_fused_stores_and_joins() {
    let mut e = engine();
    assert_eq!(
        eval(
            &mut e,
            r#"
        var visits=0;
        function Entry(a,b){this.a=a;this.b=b}
        function build(f){return f()}
        function replace(a){a[1]=a[0]+2;return a}
        function inspect(x,i,mode){
            ++visits;
            var row=x.a;
            var first=row[0];
            replace(row);
            if(first!==row[0])return -1;
            var second=row[i];
            if(mode===1)row=x.b;
            if(mode===2)x=row[2];
            return first+second+row[1]+x.a[0]
        }
        function probe(mode,i){
            var make=build(function(){return function(a){return new Entry(a,null)}});
            return inspect(make([3,mode,null]),i,mode)
        }
        for(var j=0;j<60;j++)probe(0,1);
        probe(0,0)
        "#
        ),
        "14"
    );
    let n = hits(&e, "probe");
    assert!(n > 40, "{n}");
    assert_eq!(
        eval(
            &mut e,
            r#"
        var caught=0;
        for(var mode of [1,2])try{probe(mode,1)}catch(e){if(e instanceof TypeError)++caught}
        var keyCalls=0;
        var result=probe(0,{toString:function(){++keyCalls;return "1"}});
        [visits,caught,keyCalls,result,probe(0,9)].join("/")
        "#
        ),
        "64/2/1/16/NaN"
    );
    assert_eq!(hits(&e, "probe"), n);
}

#[test]
fn receiver_workloads_execute_natively() {
    let mut e = engine();
    eval(&mut e, "var rounds = 80;");
    eval(
        &mut e,
        include_str!("../../../../../scripts/bench-region-receivers.js"),
    );
    for name in ["formula", "clipping", "viewport", "routes", "signal"] {
        let n = hits(&e, name);
        assert!(n > 60, "expected native calls for {name}, got {n}");
    }
}

#[test]
fn fused_local_replacement_requires_a_fresh_guard() {
    let mut e = engine();
    assert_eq!(
        eval(
            &mut e,
            r#"
        var writes=0;
        function Row(a,b){this.a=a;this.b=b}
        function apply(f){return f()}
        function read(row){
            ++writes;
            var values=row.a;
            var first=values[0];
            values=row.b;
            return first+values[0]
        }
        function query(n){
            var make=apply(function(){return function(x){return [x]}});
            var other=null;
            if(n>=0)other=make(n);
            return read(new Row(make(3),other))
        }
        for(var j=0;j<60;j++)query(j);
        query(4)
        "#
        ),
        "7"
    );
    let n = hits(&e, "query");
    assert!(n > 40, "{n}");
    assert_eq!(
        eval(
            &mut e,
            "try{query(-1)}catch(e){if(e instanceof TypeError)writes}"
        ),
        "62"
    );
    assert_eq!(hits(&e, "query"), n);
}
