use super::*;
use crate::{Completion, Engine};

fn eval(e: &mut Engine, source: &str) -> String {
    match e.eval(source, false).unwrap() {
        Completion::Value(s) => s,
        Completion::Throw { name, message } => panic!("{name}: {message}"),
    }
}
fn build(e: &mut Engine, source: &str) -> Box<Code> {
    eval(e, source);
    let i = &e.interp;
    let Value::Obj(f) = i.global.borrow().props.get("compute").unwrap().value() else {
        panic!()
    };
    let chunk = {
        let b = f.borrow();
        let Callable::User(u) = &b.call else { panic!() };
        u.func.code.get().unwrap().as_ref().unwrap().clone()
    };
    compile(i, &chunk).expect("native graph")
}
#[test]
fn live_arguments_and_globals() {
    let mut e = Engine::new();
    let code = build(
        &mut e,
        r#"
        var config={step:3};
        function Point(x){this.x=x}
        Point.prototype.advance=function(){this.x=this.x+config.step};
        function compute(n){
            var p=new Point(n);
            for(var i=0;i<n;i++)p.advance();
            return p.x
        }
        for(var warm=0;warm<150;warm++)compute(5);
    "#,
    );
    let call = |e: &Engine, n| code.run(&e.interp, &[Value::Num(n)]);
    assert!(matches!(call(&e, 7.), Some(Value::Num(28.))));
    eval(&mut e, "config.step=8");
    assert!(matches!(call(&e, 4.), Some(Value::Num(36.))));
    assert!(call(&e, 2.5).is_none());
    eval(&mut e, "Point.prototype.advance=function(){this.x=100}");
    assert!(call(&e, 7.).is_none());
    assert_eq!(eval(&mut e, "compute(7)"), "100");
}

#[test]
fn array_growth_and_failed_publication() {
    let mut e = Engine::new();
    let code = build(
        &mut e,
        r#"
        var published,before;
        function Result(){this.total=0}
        function compute(n){
            published=new Result();
            var values=new Array();
            for(var j=0;j<n;j++)values.push(j);
            while(values.length>0)published.total=published.total+values.pop();
            return published.total
        }
        for(var warm=0;warm<150;warm++)compute(7)
    "#,
    );
    assert!(matches!(
        code.run(&e.interp, &[Value::Num(101.)]),
        Some(Value::Num(5050.))
    ));
    eval(&mut e, "before=published");
    assert!(code.run(&e.interp, &[Value::Num(1000000.)]).is_none());
    assert_eq!(
        eval(&mut e, "before===published && published.total"),
        "5050"
    );
    assert!(matches!(
        code.run(&e.interp, &[Value::Num(2.)]),
        Some(Value::Num(1.))
    ));
    assert_eq!(
        eval(&mut e, "before!==published && published instanceof Result"),
        "true"
    );
}

#[test]
fn inherited_setter_forces_fallback() {
    let mut e = Engine::new();
    let code = build(
        &mut e,
        r#"
        var count=0; function Boxed(i){this.x=i}
        function compute(n){
            var x=new Boxed(n);
            for(var j=0;j<n;j++)x.x=j;
            return x.x
        }
        for(var warm=0;warm<150;warm++)compute(4);
    "#,
    );
    assert!(matches!(
        code.run(&e.interp, &[Value::Num(7.)]),
        Some(Value::Num(6.))
    ));
    eval(
        &mut e,
        "Object.defineProperty(Boxed.prototype,'x',{set:function(){count++}})",
    );
    assert!(code.run(&e.interp, &[Value::Num(7.)]).is_none());
    assert_eq!(eval(&mut e, "compute(7); count"), "8");
}

#[test]
fn revisiting_a_mutated_graph_reads_the_live_endpoints() {
    let mut e = Engine::new();
    let code = build(
        &mut e,
        r#"
        var mode={forward:1};
        function Node(x){this.data=x}
        function Edge(a,b){this.left=a;this.right=b;this.dir=1}
        Edge.prototype.src=function(){return this.dir==mode.forward?this.left:this.right};
        Edge.prototype.dst=function(){return this.dir==mode.forward?this.right:this.left};
        Edge.prototype.applyValue=function(){this.dst().data=this.src().data};
        function List(){this.items=new Array()}
        List.prototype.count=function(){return this.items.length};
        List.prototype.get=function(i){return this.items[i]};
        List.prototype.walk=function(){
            for(var i=0;i<this.count();i++){var edge=this.get(i);edge.applyValue()}
        };
        function compute(n){
            var a=new Node(0),b=new Node(0),c=new Node(0),d=new Node(0);
            var first=new Edge(a,b), second=new Edge(b,c), list=new List();
            list.items.push(first); list.items.push(second);
            list.items.push(new Edge(c,c));list.items.push(new Edge(d,d));list.items.push(new Edge(a,a));
            for(var j=0;j<n;j++){
                a.data=j;
                list.walk();
                if(j==3)second.right=d;
            }
            return c.data*100+d.data;
        }
        for(var warm=0;warm<150;warm++)compute(8);
    "#,
    );
    for (n, want) in [(5., 304.), (3., 200.), (28., 327.)] {
        assert!(matches!(code.run(&e.interp,&[Value::Num(n)]),Some(Value::Num(v)) if v==want));
    }
    eval(&mut e, "mode.forward=0");
    assert!(matches!(
        code.run(&e.interp, &[Value::Num(9.)]),
        Some(Value::Num(0.))
    ));
}

#[test]
fn arithmetic_uses_both_branches_and_bails_on_inexact_results() {
    let mut e = Engine::new();
    let code = build(
        &mut e,
        r#"
        var mode={encode:1};
        function Cell(v){this.x=v}
        function Transform(a,b,k,offset,mode){
            this.source=a;this.target=b;this.factor=k;this.shift=offset;this.mode=mode
        }
        Transform.prototype.run=function(){
            if(this.mode===mode.encode){
                this.target.x=this.source.x*this.factor.x+this.shift.x
            }else{
                this.source.x=(this.target.x-this.shift.x)/this.factor.x
            }
        };
        function compute(x,k,dir){
            var a=new Cell(x),b=new Cell(x),t=new Transform(a,b,new Cell(k),new Cell(3),dir);
            for(var i=0;i<2;i++)t.run();
            return a.x+b.x
        }
        for(var warm=0;warm<150;warm++)compute(9,2,warm%2)
    "#,
    );
    let run = |x, k, dir| code.run(&e.interp, &[Value::Num(x), Value::Num(k), Value::Num(dir)]);
    assert!(matches!(run(11., 4., 1.), Some(Value::Num(58.))));
    assert!(matches!(run(11., 4., 0.), Some(Value::Num(13.))));
    assert!(run(10., 4., 0.).is_none());
    assert!(run(10., 0., 0.).is_none());
    assert!(run(-1., 0., 1.).is_none());
    assert!(run(100000., 100000., 1.).is_none());
}

#[test]
fn private_method_loop_rechecks_inputs() {
    let mut e = Engine::new();
    let code = build(
        &mut e,
        r#"
        var settings={seed:9}, size=4;
        function Item(v){this.step=v}
        function Batch(){this.items=new Array(size)}
        Batch.prototype.step=function(){
            var n=settings.seed;
            for(var i=0;i<this.items.length;i++){
                n=((n>>1) ^ (n&1)) | 2;
                this.items[i]=new Item(n);
            }
            return this.items[0].step
        };
        function compute(){var batch=new Batch();return batch.step()}
        for(var warm=0;warm<12;warm++)compute();
    "#,
    );
    let run = |e: &Engine| code.run(&e.interp, &[]);
    assert!(matches!(run(&e), Some(Value::Num(7.))));
    assert!(matches!(run(&e), Some(Value::Num(7.))));
    eval(&mut e, "settings.seed=-8");
    assert!(matches!(run(&e), Some(Value::Num(-2.))));
    eval(&mut e, "size=17");
    assert!(run(&e).is_none());
    eval(&mut e, "size=1;settings.seed=4");
    assert!(matches!(run(&e), Some(Value::Num(2.))));
    eval(
        &mut e,
        "Object.defineProperty(Batch.prototype,'step',{writable:false})",
    );
    assert!(run(&e).is_none());
    eval(
        &mut e,
        "Object.defineProperty(Batch.prototype,'step',{value:function(){return 77},writable:true})",
    );
    assert!(run(&e).is_none());
    assert_eq!(eval(&mut e, "compute()"), "77");
}

#[test]
fn sized_arrays_clear_holes_and_reject_non_lengths() {
    let mut e = Engine::new();
    let code = build(
        &mut e,
        r#"
        function compute(n){
            var xs=new Array(n);
            for(var i=1;i<n;i++)xs[i]=i;
            xs.push(42);
            if(xs.pop()!=42)return -1;
            return xs[0]
        }
        compute(3);
    "#,
    );
    for n in [1., 16., 4.] {
        assert!(matches!(
            code.run(&e.interp, &[Value::Num(n)]),
            Some(Value::Undefined)
        ));
    }
    for v in [Value::Num(-1.), Value::Num(17.), Value::Bool(true)] {
        assert!(code.run(&e.interp, &[v]).is_none());
    }
    eval(&mut e, "Array.prototype[0]=17");
    assert!(code.run(&e.interp, &[Value::Num(2.)]).is_none());
    assert_eq!(eval(&mut e, "compute(2)"), "17");
}

#[test]
fn traced_list_walk_rebuilds_nodes_and_guards_its_entry() {
    let mut e = Engine::new();
    let code = build(
        &mut e,
        r#"
        var seed=7;
        function Link(next, weight){this.next=next; this.weight=weight}
        Link.prototype.advance=function(acc){
            acc.total=acc.total+this.weight;
            return this.next
        };
        function Walk(head){this.head=head;this.total=0}
        Walk.prototype.visit=function(){
            while(this.head!=null){this.head=this.head.advance(this)}
        };
        function compute(){
            var a=new Link(null,seed),b=new Link(a,3),w=new Walk(b);
            w.visit();
            return w.total
        }
        for(var warm=0;warm<12;warm++)compute();
    "#,
    );
    for _ in 0..3 {
        assert!(matches!(code.run(&e.interp, &[]), Some(Value::Num(10.))));
    }
    // An ordinary, untraced graph can consume the new weight directly.
    // The trace must instead reject the changed node before its first store.
    eval(&mut e, "seed=11");
    assert!(code.run(&e.interp, &[]).is_none());
    assert_eq!(eval(&mut e, "compute()"), "14");
    eval(&mut e, "seed=7");
    assert!(matches!(code.run(&e.interp, &[]), Some(Value::Num(10.))));
    eval(
        &mut e,
        "Link.prototype.advance=function(acc){acc.total++;return this.next}",
    );
    assert!(code.run(&e.interp, &[]).is_none());
    assert_eq!(eval(&mut e, "compute()"), "2");
}
