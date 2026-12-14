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

#[test]
fn arithmetic_visits_recheck_topology_tags_and_live_operands() {
    let mut e = Engine::new();
    let code = build(
        &mut e,
        r#"
        var policy={forward:1}, calls=0;
        function Cell(x){this.x=x}
        function Link(a,b,d){this.a=a;this.b=b;this.dir=d}
        Link.prototype.apply=function(){
            if(this.dir===policy.forward){this.b.x=this.a.x+this.b.x}
            else{this.a.x=this.b.x/this.a.x}
        };
        function Sum(a,b){this.a=a;this.b=b}
        Sum.prototype.apply=function(){this.a.x=this.a.x+this.b.x};
        function Sheet(){this.rows=new Array()}
        Sheet.prototype.run=function(){
            for(var i=0;i<this.rows.length;i++){var row=this.rows[i];row.apply()}
        };
        function compute(n,mode){
            var sheet=new Sheet(),a=new Cell(1),b=new Cell(2),c=new Cell(3);
            var first=new Link(a,b,1),second=new Sum(c,b);
            sheet.rows.push(first);sheet.rows.push(second);
            for(var j=0;j<n;j++){
                sheet.run();
                if(j==1){
                    if(mode==1)first.b=c;
                    if(mode==2)sheet.rows[0]=second;
                    if(mode==3)first.dir=0;
                    if(mode==4)sheet.rows.push(new Sum(a,c));
                    if(mode==5)first.a=null;
                }
            }
            return a.x+b.x+c.x
        }
        for(var warm=0;warm<150;warm++)compute(5,0)
    "#,
    );
    let run = |e: &Engine, n, mode| code.run(&e.interp, &[Value::Num(n), Value::Num(mode)]);
    for (mode, expected) in [
        [6., 15., 21., 66.],
        [6., 15., 20., 45.],
        [6., 15., 23., 63.],
        [6., 15., 22., 39.],
        [6., 15., 36., 10716.],
    ]
    .into_iter()
    .enumerate()
    {
        for (n, want) in [0., 2., 3., 8.].into_iter().zip(expected) {
            assert!(matches!(run(&e,n,mode as f64),Some(Value::Num(v)) if v==want));
        }
    }
    assert!(run(&e, 4., 5.).is_none());
    assert_eq!(
        eval(&mut e, "try{compute(4,5)}catch(e){e.name}"),
        "TypeError"
    );
    eval(&mut e, "Sum.prototype.apply=function(){calls++;this.a.x=9}");
    assert!(run(&e, 5., 0.).is_none());
    assert_eq!(eval(&mut e, "compute(5,0);calls"), "5");
}

#[test]
fn arithmetic_replay_deopts_before_publishing() {
    let mut e = Engine::new();
    let code = build(
        &mut e,
        r#"
        var result,old;
        function Node(x){this.x=x}
        function Divide(a,b,c){this.a=a;this.b=b;this.c=c}
        Divide.prototype.step=function(){this.c.x=this.a.x/this.b.x};
        function Batch(){this.tasks=new Array()}
        Batch.prototype.run=function(){
            for(var i=0;i<this.tasks.length;i++){var task=this.tasks[i];task.step()}
        };
        function compute(k){
            result=new Node(0);
            var a=new Node(24),b=new Node(2),batch=new Batch();
            batch.tasks.push(new Divide(a,b,result));
            for(var i=0;i<2;i++){batch.run();b.x=k}
            return result.x
        }
        for(var warm=0;warm<150;warm++)compute(4);
        old=result
    "#,
    );
    for k in [0., 5., -2.] {
        assert!(code.run(&e.interp, &[Value::Num(k)]).is_none());
        assert_eq!(eval(&mut e, "old===result && result.x"), "6");
    }
    assert!(matches!(
        code.run(&e.interp, &[Value::Num(6.)]),
        Some(Value::Num(4.))
    ));
    assert_eq!(eval(&mut e, "old!==result && result.x"), "4");
}

#[test]
fn copy_stream_rechecks_links_and_preserves_intermediate_stores() {
    let mut e = Engine::new();
    let code = build(
        &mut e,
        r#"
        var config={positive:1};
        function Pin(x){this.x=x}
        function Relay(a,b){this.a=a;this.b=b;this.dir=1}
        Relay.prototype.source=function(){return this.dir==config.positive?this.a:this.b};
        Relay.prototype.target=function(){return this.dir==config.positive?this.b:this.a};
        Relay.prototype.send=function(){this.target().x=this.source().x};
        function Network(){this.relays=new Array()}
        Network.prototype.fire=function(){
            for(var i=0;i<this.relays.length;i++){var r=this.relays[i];r.send()}
        };
        function compute(n,cut){
            var net=new Network(),root=new Pin(0),prev=root,other=new Pin(23);
            for(var i=0;i<n;i++){
                var node=new Pin(i);
                net.relays.push(new Relay(prev,node));
                prev=node
            }
            net.relays.push(new Relay(prev,root));
            for(var j=0;j<5;j++){
                root.x=j+1;
                net.fire();
                if(j==1)net.relays[cut].a=other
            }
            return root.x+net.relays[0].b.x+prev.x
        }
        for(var warm=0;warm<150;warm++)compute(12,3)
    "#,
    );
    for n in [1., 7., 8., 9., 15., 80.] {
        let call = |cut| code.run(&e.interp, &[Value::Num(n), Value::Num(cut)]);
        assert!(matches!(call(0.), Some(Value::Num(69.))));
        assert!(matches!(call(n), Some(Value::Num(33.))));
    }
}

#[test]
fn shared_predicate_branch_observes_both_predecessors() {
    let mut e = Engine::new();
    let code = build(
        &mut e,
        r#"
        var options={off:0};
        function Switch(x){this.x=x}
        Switch.prototype.active=function(){return this.x!=options.off};
        function compute(n){
            var first=new Switch(1),second=new Switch(0),total=0;
            for(var i=0;i<n;i++){
                var s=first;
                if(i&1)s=second;
                if(s!=second && s.active())total++;
            }
            return total
        }
        for(var warm=0;warm<150;warm++)compute(5)
    "#,
    );
    assert!(matches!(
        code.run(&e.interp, &[Value::Num(19.)]),
        Some(Value::Num(10.))
    ));
    eval(&mut e, "options.off=1");
    assert!(matches!(
        code.run(&e.interp, &[Value::Num(19.)]),
        Some(Value::Num(0.))
    ));
    eval(&mut e, "options.off={valueOf:function(){throw 42}}");
    assert!(code.run(&e.interp, &[Value::Num(19.)]).is_none());
    assert_eq!(eval(&mut e, "try{compute(19)}catch(e){e}"), "42");
}

#[test]
fn indexed_loop_keeps_live_length_data_and_final_index() {
    let mut e = Engine::new();
    let code = build(
        &mut e,
        r#"
        function Queue(){this.data=new Array()}
        Queue.prototype.size=function(){return this.data.length};
        Queue.prototype.at=function(k){return this.data[k]};
        Queue.prototype.add=function(value){this.data.push(value)};
        function compute(n){
            var q=new Queue(),alias=q,total=0;
            q.add(1);
            for(var i=0;i<q.size();i++){
                var v=q.at(i);
                if(v<n)alias.add(v+1);
                total=total+v
            }
            return total+i
        }
        for(var warm=0;warm<150;warm++)compute(9)
    "#,
    );
    for n in [1, 2, 3, 7, 64, 127] {
        let want = (n * (n + 1) / 2 + n) as f64;
        assert!(
            matches!(code.run(&e.interp,&[Value::Num(n as f64)]),Some(Value::Num(v)) if v==want)
        );
    }
    eval(
        &mut e,
        "Queue.prototype.at=function(k){return this.data[k]+1}",
    );
    assert!(code.run(&e.interp, &[Value::Num(7.)]).is_none());
    assert_eq!(eval(&mut e, "compute(7)"), "24");
}

#[test]
fn indexed_loop_invalidates_across_calls_and_local_reassignment() {
    let mut e = Engine::new();
    let code = build(
        &mut e,
        r#"
        function Jobs(){this.tasks=new Array()}
        Jobs.prototype.count=function(){return this.tasks.length};
        Jobs.prototype.read=function(i){return this.tasks[i]};
        Jobs.prototype.replace=function(other){this.tasks=other.tasks};
        function compute(mode){
            var q=new Jobs(),other=new Jobs(),total=0;
            q.tasks.push(1);q.tasks.push(2);
            other.tasks.push(3);other.tasks.push(4);other.tasks.push(5);
            for(var i=0;i<q.count();i++){
                var task=q.read(i);
                total=total+task;
                if(mode==1)q.replace(other);
                if(mode==2)q=other
            }
            return total
        }
        for(var warm=0;warm<150;warm++)compute(warm%3)
    "#,
    );
    for (mode, want) in [(0., 3.), (1., 10.), (2., 10.)] {
        assert!(matches!(code.run(&e.interp,&[Value::Num(mode)]),Some(Value::Num(v)) if v==want));
    }
}

#[test]
fn formula_scratch_is_bounded_and_reset_after_overflow() {
    let mut e = Engine::new();
    let code = build(
        &mut e,
        r#"
        function Amount(n){this.n=n}
        function Charge(sum,rate){this.sum=sum;this.rate=rate}
        Charge.prototype.bill=function(){this.sum.n=this.sum.n+this.rate.n};
        function Ledger(){this.lines=new Array()}
        Ledger.prototype.billAll=function(){
            for(var i=0;i<this.lines.length;i++){var row=this.lines[i];row.bill()}
        };
        function compute(n){
            var sum=new Amount(0),rate=new Amount(1),book=new Ledger();
            var charge=new Charge(sum,rate);
            for(var i=0;i<n;i++)book.lines.push(charge);
            book.billAll();
            rate.n=2;
            book.billAll();
            return sum.n
        }
        for(var warm=0;warm<150;warm++)compute(8)
    "#,
    );
    let run = |n| code.run(&e.interp, &[Value::Num(n)]);
    // Two inputs, one destination and the program tag use 16 bytes.
    assert!(matches!(run(2048.), Some(Value::Num(6144.))));
    assert!(run(2049.).is_none());
    assert!(matches!(run(0.), Some(Value::Num(0.))));
    assert!(matches!(run(3.), Some(Value::Num(9.))));
}

#[test]
fn private_setup_copies_cycles_but_keeps_scenario_arguments_live() {
    let mut e = Engine::new();
    let code = build(
        &mut e,
        r#"
        var settings={weight:2}, published, previous;
        function Result(){this.sum=0}
        function Item(v){this.v=v;this.next=null}
        Item.prototype.read=function(){return this.v};
        function compute(n,edits){
            published=new Result();
            var head=new Item(1),tail=head;
            for(var i=0;i<n;i++){
                tail.next=new Item(settings.weight);
                tail=tail.next;
                tail.next=head;
            }
            for(var j=0;j<edits;j++){
                published.sum=published.sum+head.read();
                head.v=head.v+10;
                head=head.next;
            }
            return published.sum
        }
        for(var warm=0;warm<150;warm++)compute(2,4);
    "#,
    );
    let run = |e: &Engine, n, t| code.run(&e.interp, &[Value::Num(n), Value::Num(t)]);
    let check =
        |e: &Engine, n, t, want| assert!(matches!(run(e,n,t),Some(Value::Num(v)) if v==want));
    check(&e, 2., 4., 16.);
    check(&e, 2., 2., 3.);
    assert!(code.setup.as_ref().unwrap().borrow().captured());
    eval(&mut e, "previous=published");
    check(&e, 2., 5., 28.);
    assert_eq!(eval(&mut e, "previous!==published && previous.sum"), "3");
    check(&e, 2., 0., 0.);
    check(&e, 1., 3., 14.);
    assert!(!code.setup.as_ref().unwrap().borrow().captured());
    check(&e, 1., 4., 26.);
    eval(&mut e, "settings.weight=7");
    check(&e, 1., 4., 36.);
    check(&e, 1., 2., 8.);
    eval(&mut e, "previous=published");
    assert!(run(&e, 1., 1100000.).is_none());
    assert_eq!(eval(&mut e, "previous===published && published.sum"), "8");
    check(&e, 1., 3., 19.);
    eval(
        &mut e,
        "var hits=0; Item.prototype.read=function(){hits++;throw this.v}",
    );
    assert!(run(&e, 1., 2.).is_none());
    assert_eq!(eval(&mut e, "try{compute(1,2)}catch(x){x+'/'+hits}"), "1/1");
}

#[test]
fn private_setup_guards_construction_and_replays_only_private_work() {
    let mut e = Engine::new();
    let code = build(
        &mut e,
        r#"
        function Line(q){this.q=q}
        function compute(n, factor){
            var a=new Array();
            for(var i=0;i<n;i++)a.push(new Line(i));
            var sum=0;
            for(var j=0;j<n;j++)sum=sum+a[j].q*factor;
            return sum
        }
        for(var warm=0;warm<150;warm++)compute(12,3)
    "#,
    );
    let run = |e: &Engine, n, f| code.run(&e.interp, &[Value::Num(n), Value::Num(f)]);
    for (n, f, want) in [
        (12., 3., 198.),
        (12., 0., 0.),
        (12., 2., 132.),
        (50., 1., 1225.),
        (50., 2., 2450.),
    ] {
        assert!(matches!(run(&e,n,f),Some(Value::Num(v)) if v==want));
    }
    assert!(code.setup.as_ref().unwrap().borrow().captured());
    // A large setup fits the arena but exceeds the template limit.
    // Exercise cold execution, suspension, then disabled capture.
    for _ in 0..3 {
        assert!(matches!(run(&e, 10000., 1.), Some(Value::Num(49995000.))));
        assert!(!code.setup.as_ref().unwrap().borrow().captured());
    }
    for _ in 0..2 {
        assert!(matches!(run(&e, 50., 2.), Some(Value::Num(2450.))));
    }
    assert!(code.setup.as_ref().unwrap().borrow().captured());
    eval(
        &mut e,
        "var writes=0;Object.defineProperty(Line.prototype,'q',{set:function(x){writes++;throw x}})",
    );
    assert!(run(&e, 50., 2.).is_none());
    assert_eq!(
        eval(&mut e, "try{compute(50,2)}catch(x){x+'/'+writes}"),
        "0/1"
    );
}
