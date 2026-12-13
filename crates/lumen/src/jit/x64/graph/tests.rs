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

const HISTORY: &str = r#"
    function Entry(x,prev){this.x=x;this.prev=prev}
    function History(){this.head=new Entry(-1,null)}
    History.prototype.add=function(x){
        this.head=new Entry(x,this.head);
        this.head.extra=this.head.prev;
    };
    var history=new History(), rounds=2, alias=null, r=null;
    function compute(){
        for(var j=0;j<rounds;j++)history.add(j);
    }
    for(var warm=0;warm<40;warm++)compute();
    history=new History();
"#;

#[test]
fn persistent_records_keep_aliases_order_and_guards() {
    let mut e = Engine::new();
    let code = build(&mut e, HISTORY);
    for _ in 0..3 {
        assert!(matches!(code.run(&e.interp, &[]), Some(Value::Undefined)));
    }
    assert_eq!(eval(&mut e,"r=history.head; [Object.keys(r),r.prev===r.extra,r.x,r.prev.x,r.prev.prev.prev.prev.prev.prev.x].join('/')"),"x,prev,extra/true/1/0/-1");
    assert!(code.run(&e.interp, &[]).is_none());
    eval(&mut e, "compute()");
    assert_eq!(eval(&mut e, "history.head.prev.prev===r"), "true");
}

#[test]
fn persistent_records_reject_existing_alias_and_changed_prototype() {
    let mut e = Engine::new();
    let code = build(&mut e, HISTORY);
    eval(&mut e, "alias=history.head");
    assert!(code.run(&e.interp, &[]).is_none());
    eval(&mut e, "alias=null");
    assert!(code.run(&e.interp, &[]).is_some());
    eval(
        &mut e,
        "Object.defineProperty(Entry.prototype,'extra',{set:function(x){this.x=99}})",
    );
    assert!(code.run(&e.interp, &[]).is_none());
    assert_eq!(eval(&mut e, "compute();history.head.x"), "99");
}

#[test]
fn failed_record_region_rolls_back_closure_and_fields() {
    let mut e = Engine::new();
    let code = build(
        &mut e,
        r#"
    function Cell(x){this.x=x}
    function Boxed(){this.current=new Cell(0)}
    Boxed.prototype.put=function(x){this.current=new Cell(x)};
    var box=new Boxed(), stop=false;
    var source=(function(){var n=0;return function(){n=(n+1)|0;return (n&255)/256}})();
    function compute(){
        for(var j=0;j<2;j++){box.put(source());if(stop)throw 'stop'}
    }
    for(var warm=0;warm<40;warm++)compute();
    "#,
    );
    assert!(code.run(&e.interp, &[]).is_some());
    eval(&mut e, "stop=true");
    assert!(code.run(&e.interp, &[]).is_none());
    assert_eq!(
        eval(&mut e, "[box.current.x*256,source()*256].join('/')"),
        "82/83"
    );
}

#[test]
fn record_literals_keep_per_call_inputs_and_independent_children() {
    let mut e = Engine::new();
    let code = build(
        &mut e,
        r#"
    function make(depth,s){
        if(depth==0)return {values:[1,2],label:'n='+s};
        return {a:make(depth-1,s),b:make(depth-1,s)}
    }
    function Cell(data){this.data=data}
    function View(){this.item=new Cell(null)}
    View.prototype.set=function(x){this.item=new Cell(x)};
    var view=new View(), level=2;
    var source=(function(){var n=0;return function(){n=(n+1)|0;return (n&255)/256}})();
    function compute(){
        for(var j=0;j<2;j++)view.set(make(level,String(source())));
    }
    for(var warm=0;warm<40;warm++)compute();
    view=new View();
    "#,
    );
    assert!(code.run(&e.interp, &[]).is_some());
    eval(&mut e, "level=1");
    assert!(code.run(&e.interp, &[]).is_some());
    assert_eq!(
        eval(
            &mut e,
            "var d=view.item.data;d.a.values[0]=9; [d.b.values[0],d.a.label,d.a===d.b].join('/')"
        ),
        "1/n=0.328125/false"
    );
}

fn global_value(e: &Engine, name: &str) -> Value {
    e.interp.global.borrow().props.get(name).unwrap().value()
}

fn bind_owner(e: &Engine, receiver: &Value, args: &[Value]) -> Box<Code> {
    let Value::Obj(f) = global_value(e, "compute") else {
        panic!()
    };
    let b = f.borrow();
    let Callable::User(u) = &b.call else { panic!() };
    let c = u.func.code.get().unwrap().as_ref().unwrap();
    compile_call(&e.interp, c, receiver, args).expect("persistent graph")
}

#[test]
fn argument_queues_preserve_identity_after_compaction() {
    let mut e = Engine::new();
    eval(
        &mut e,
        r#"
        function compute(q,n) {
          for(let j=0;j<n;j++) {
            const item={id:q.count,next:null,owner:q};
            q.tail.next=item;
            q.tail=item;
            q.head=q.head.next;
            q.count++;
          }
          return q.count;
        }
        function queue(){
          const head={id:0,next:null,owner:null};
          const tail={id:1,next:null,owner:null};
          const q={head:head,tail:tail,count:2};
          head.next=tail;head.owner=q;tail.owner=q;
          return q;
        }
        var jobs=queue(),other=queue();
        for(var warm=0;warm<40;warm++)compute(other,2);
    "#,
    );
    let args = [global_value(&e, "jobs"), Value::Num(41.)];
    let code = bind_owner(&e, &Value::Undefined, &args);
    assert!(code
        .run(&e.interp, &[global_value(&e, "other"), Value::Num(41.)])
        .is_none());
    for batch in 1..=120 {
        assert!(
            matches!(code.run(&e.interp,&args),Some(Value::Num(v)) if v==f64::from(2+41*batch))
        );
    }
    assert_eq!(eval(&mut e,"[Object.keys(jobs),Object.keys(jobs.tail),jobs.head.id,jobs.tail.id,jobs.tail.owner===jobs,jobs.head.next===jobs.tail,other.count].join('/')"),"head,tail,count/id,next,owner/4920/4921/true/true/82");
}

#[test]
fn class_method_with_circular_links_and_changed_receiver() {
    let mut e = Engine::new();
    eval(
        &mut e,
        r#"
        class Group {
          constructor(){
            this.head={n:1,next:null};
            this.tail={n:2,next:this.head};
            this.head.next=this.tail;
          }
          advance(n){
            for(let k=0;k<n;k++) {
              this.head.n++;
              this.head=this.head.next;
            }
            return this;
          }
        }
        var compute=Group.prototype.advance, team=new Group(), other=new Group();
        for(var warm=0;warm<40;warm++)other.advance(1)
    "#,
    );
    let team = global_value(&e, "team");
    let args = [Value::Num(5.)];
    let code = bind_owner(&e, &team, &args);
    assert!(code.local_only);
    assert!(code
        .run_call(&e.interp, &global_value(&e, "other"), &args)
        .is_none());
    let Some(Value::Obj(result)) = code.run_call(&e.interp, &team, &args) else {
        panic!()
    };
    let Value::Obj(owner) = &team else { panic!() };
    assert!(Rc::ptr_eq(owner, &result));
    assert_eq!(eval(&mut e,"[team.head===team.tail,team.tail.n,team.tail.next.n,team.tail.next.next===team.tail].join('/')"),"true/4/4/true");
}

#[test]
fn external_alias_blocks_import_even_with_internal_aliases() {
    let mut e = Engine::new();
    eval(
        &mut e,
        r#"
        function compute(q) {
          for(let j=0;j<3;j++){q.first.x++;q.first=q.first.next}
        }
        var q={first:{x:0,next:null},last:null};
        q.last=q.first; q.first.next=q.first;
        for(var warm=0;warm<40;warm++)compute(q);
        var held=q.first;
    "#,
    );
    let args = [global_value(&e, "q")];
    let code = bind_owner(&e, &Value::Undefined, &args);
    assert!(code.run(&e.interp, &args).is_none());
    assert_eq!(eval(&mut e, "held.x"), "120");
    eval(&mut e, "held=null");
    assert!(code.run(&e.interp, &args).is_some());
    assert_eq!(
        eval(
            &mut e,
            "[q.first.x,q.first===q.last,q.first===q.first.next].join('/')"
        ),
        "123/true/true"
    );
}

#[test]
fn ordinary_lexical_errors_discard_partial_record_writes() {
    let mut e = Engine::new();
    eval(
        &mut e,
        r#"
        var q={front:{x:1}},fail=false;
        function compute(q,fail){
          for(let i=0;i<2;i++){
            q.front.x++;
            if(fail)return late;
            let late=3;
          }
        }
        for(var warm=0;warm<40;warm++)compute(q,false)
    "#,
    );
    let args = [global_value(&e, "q"), Value::Bool(true)];
    let code = bind_owner(&e, &Value::Undefined, &args);
    assert!(code.run(&e.interp, &args).is_none());
    assert_eq!(eval(&mut e, "q.front.x"), "81");
    assert_eq!(
        eval(&mut e, "try{compute(q,true)}catch(e){e.name}"),
        "ReferenceError"
    );
}

#[test]
fn large_ring_swaps_preserve_live_inputs_and_rollback() {
    let mut e = Engine::new();
    eval(
        &mut e,
        r#"
        var step=1;
        function compute(q,n,fail) {
          for (let i=0;i<n;i++){
            q.cursor.x=q.cursor.x+step;
            q.cursor=q.cursor.next;
          }
          if(fail)throw 1;
          return q.cursor.x;
        }
        function ring(n){
          const start={x:0,next:null};
          let p=start;
          for(let j=1;j<n;j++){
            p.next={x:0,next:null};
            p=p.next;
          }
          p.next=start;
          return {cursor:start};
        }
        var tiny=ring(2);
        for(var warm=0;warm<40;warm++)compute(tiny,3,false);
        var jobs=ring(6000);
    "#,
    );
    let mut args = [
        global_value(&e, "jobs"),
        Value::Num(6000.),
        Value::Bool(false),
    ];
    let code = bind_owner(&e, &Value::Undefined, &args);
    assert!(matches!(code.run(&e.interp, &args), Some(Value::Num(1.))));
    eval(&mut e, "step=7");
    assert!(matches!(code.run(&e.interp, &args), Some(Value::Num(8.))));
    args[2] = Value::Bool(true);
    assert!(code.run(&e.interp, &args).is_none());
    args[2] = Value::Bool(false);
    eval(&mut e, "step=-2");
    assert!(matches!(code.run(&e.interp, &args), Some(Value::Num(6.))));
    assert_eq!(eval(&mut e, "jobs.cursor.next.x"), "6");
}
