use super::*;
use crate::{Completion, Engine};

fn eval(e: &mut Engine, source: &str) -> String {
    match e.eval(source, false).unwrap() {
        Completion::Value(s) => s,
        Completion::Throw { name, message } => panic!("{name}: {message}"),
    }
}
fn get(e: &Engine, key: &str) -> Value {
    e.interp.global.borrow().props.get(key).unwrap().value()
}
fn setup() -> (Engine, Box<Code>) {
    let mut e = Engine::new();
    eval(
        &mut e,
        r#"
 var total=0;
 function make(){return function(){this.init.apply(this,arguments)}}
 var Pair=make();
 Pair.prototype.init=function(a,b){this.a=a;this.b=b};
 Pair.prototype.norm=function(){return Math.sqrt(this.a*this.a+this.b*this.b)};
 function compute(points,n){
   total=0;
   this.last=null;
   for(var i=0;i<n;i++){
     for(var j=0;j<points.length;j++){
       var p=new Pair(points[j].x,points[j].y);
       if(p.a>0)total=total+p.norm();
     }
   }
   this.last=total;
   return total/2;
 }
 var box={compute:compute},points=[{x:3,y:4}];
 for(var warm=0;warm<30;warm++)box.compute(points,2);
 "#,
    );
    let Value::Obj(f) = get(&e, "compute") else {
        panic!()
    };
    let chunk = {
        let b = f.borrow();
        let Callable::User(u) = &b.call else { panic!() };
        u.func.code.get().unwrap().as_ref().unwrap().clone()
    };
    let code = record::compile(
        &e.interp,
        &chunk,
        &get(&e, "box"),
        &[get(&e, "points"), Value::Num(2.)],
    )
    .expect("numeric trace");
    (e, code)
}
fn call(e: &Engine, c: &Code, n: f64) -> Option<Value> {
    c.run(
        &e.interp,
        &get(e, "box"),
        &[get(e, "points"), Value::Num(n)],
    )
}
#[test]
fn reloads_numeric_inputs_and_defers_writes_on_exit() {
    let (mut e, c) = setup();
    eval(&mut e, "points=[{x:5,y:12}];box={compute:compute}");
    assert!(matches!(call(&e, &c, 2.), Some(Value::Num(13.))));
    assert_eq!(eval(&mut e, "total+','+box.last"), "26,26");
    assert!(call(&e, &c, 3.).is_none());
    eval(&mut e, "points[0].x=NaN");
    assert!(call(&e, &c, 2.).is_none());
    assert_eq!(eval(&mut e, "total+','+box.last"), "26,26");
    assert_eq!(eval(&mut e, "box.compute(points,2)"), "0");
}
#[test]
fn checks_method_and_builtin_identity() {
    let (mut e, c) = setup();
    eval(&mut e, "var old=Math.sqrt;Math.sqrt=function(){return 11}");
    assert!(call(&e, &c, 2.).is_none());
    assert_eq!(eval(&mut e, "box.compute(points,2)"), "11");
    eval(
        &mut e,
        "Math.sqrt=old;Pair.prototype.norm=function(){return 7}",
    );
    assert!(call(&e, &c, 2.).is_none());
    assert_eq!(eval(&mut e, "box.compute(points,2)"), "7");
}
#[test]
fn accessors_and_readonly_outputs_bail_before_effects() {
    let (mut e, c) = setup();
    eval(&mut e,"var hits=0;Object.defineProperty(Pair.prototype,'a',{set:function(){hits++},configurable:true})");
    assert!(call(&e, &c, 2.).is_none());
    assert_eq!(eval(&mut e, "hits"), "0");
    eval(
        &mut e,
        "delete Pair.prototype.a;Object.defineProperty(box,'last',{writable:false})",
    );
    assert!(call(&e, &c, 2.).is_none());
    eval(&mut e,"box={compute:compute};Object.defineProperty(points[0],'x',{get:function(){hits++;return 3}})");
    assert!(call(&e, &c, 2.).is_none());
    assert_eq!(eval(&mut e, "hits"), "0");
    assert_eq!(eval(&mut e, "box.compute(points,2);hits"), "2");
}

fn array_engine() -> Engine {
    let mut e = Engine::new();
    e.set_tier(crate::bytecode::Tier::Jit);
    e.set_tier_threshold(1);
    eval(
        &mut e,
        r#"
        var op={scale:2, at:function(x,y){return (x-y)*this.scale}};
        var fill,resize;
        (function(){
          var width=3;
          resize=function(n){width=n};
          fill=function(out,f,offset){
            var k=0;
            for(var y=0;y<2;y++){
              for(var x=0;x<width;x++){
                out[k++]=f.at(x,y)+offset;
              }
            }
            return out;
          };
        })();
        for(var j=0;j<50;j++)fill(new Array(6),op,j);
    "#,
    );
    let Value::Obj(f) = get(&e, "fill") else {
        panic!()
    };
    let b = f.borrow();
    let Callable::User(u) = &b.call else { panic!() };
    let chunk = u.func.code.get().unwrap().as_ref().unwrap();
    assert!(chunk.output_traces.borrow().has_paths());
    e
}

#[test]
fn array_fill_reloads_captures_and_preserves_identity() {
    let mut e = array_engine();
    assert_eq!(
        eval(
            &mut e,
            "op.scale=-3;var a=new Array(6);(fill(a,op,1)===a)+':'+a.join()"
        ),
        "true:1,-2,-5,4,1,-2"
    );
    assert_eq!(
        eval(&mut e, "resize(2);fill(new Array(4),op,0).join()"),
        "0,-3,3,0"
    );
    assert_eq!(
        eval(
            &mut e,
            "op.at=function(x,y){return x+y};fill(new Array(4),op,1).join()"
        ),
        "1,2,2,3"
    );
    assert_eq!(
        eval(&mut e, "Object.keys(a).join()+':'+a.pop()+':'+a.length"),
        "0,1,2,3,4,5:-2:5"
    );
}

#[test]
fn array_fill_replays_once_after_guards_fail() {
    let mut e = array_engine();
    assert_eq!(
        eval(
            &mut e,
            r#"
        var a=new Array(6),seen=0;
        Object.defineProperty(a, '2', {set:function(v){seen++;throw v}});
        try{fill(a,op,1)}catch(ex){seen+=ex}
        seen+':'+a[0]+':'+a[1]+':'+(3 in a)
    "#
        ),
        "6:1:3:false"
    );
    assert_eq!(
        eval(
            &mut e,
            r#"
        var b=new Array(6), hits=0;
        Object.defineProperty(Array.prototype,'4',{set:function(v){hits+=1+v},configurable:true});
        fill(b,op,7);
        delete Array.prototype[4];
        hits+':'+(4 in b)+':'+b[5]
    "#
        ),
        "8:false:9"
    );
    assert_eq!(
        eval(
            &mut e,
            r#"
        var reads=0;
        Object.defineProperty(op,'scale',{get:function(){return ++reads}});
        fill(new Array(6),op,0).join()+':'+reads
    "#
        ),
        "0,2,6,-4,0,6:6"
    );
}

#[test]
fn array_fill_falls_back_for_partial_or_nonextensible_destinations() {
    let mut e = array_engine();
    assert_eq!(
        eval(
            &mut e,
            r#"
        var a=new Array(6);
        Object.defineProperty(a,'1',{value:71,writable:false});
        fill(a,op,1).join()
    "#
        ),
        "1,71,5,-1,1,3"
    );
    assert_eq!(
        eval(
            &mut e,
            "fill(Object.preventExtensions(new Array(6)),op,1).join()"
        ),
        ",,,,,"
    );
    assert_eq!(
        eval(&mut e, "fill(new Array(1),op,0).join()"),
        "0,2,4,-2,0,2"
    );
}

#[test]
fn array_fill_observes_aliases_and_late_exceptions() {
    let mut e = array_engine();
    assert_eq!(
        eval(
            &mut e,
            r#"
        var dst=new Array(6), calls=0;
        op.at=function(x,y){
          ++calls;
          if(y===1 && x===1)throw dst[3];
          return x===0?y:dst[x-1]+2;
        };
        var thrown;
        try { fill(dst,op,1) } catch (e) { thrown=e }
        calls+':'+thrown+':'+dst.join()
        "#
        ),
        "5:2:1,4,7,2,,"
    );
}

#[cfg(lumen_x64)]
fn counted_engine(source: &str, name: &str) -> Engine {
    let mut e = Engine::new();
    e.set_tier(crate::bytecode::Tier::Jit);
    e.set_tier_threshold(1);
    eval(&mut e, source);
    let Value::Obj(f) = get(&e, name) else {
        panic!()
    };
    let b = f.borrow();
    let Callable::User(u) = &b.call else { panic!() };
    let chunk = u.func.code.get().unwrap().as_ref().unwrap();
    assert!(chunk.output_traces.borrow().counted.has_paths());
    e
}

#[cfg(lumen_x64)]
#[test]
fn counted_calls_recheck_aliases_guards_and_descriptors() {
    let mut e = counted_engine(
        r#"
        var count=64, seen=0;
        class Point {
          constructor(x) {this.x=x;this.y=0}
          move(q) {
            const {x,y}=this;
            this.x=x+q.x;
            this.y=x<12 ? y+1 : y-1;
            return this;
          }
        }
        var p=new Point(0), q=new Point(1);
        function walk() {
          for(let j=0;j<count;j++)p.move(q);
          return p.x+":"+p.y;
        }
        for(var k=0;k<30;k++)walk();
        "#,
        "walk",
    );
    assert_eq!(eval(&mut e, "p.x=p.y=0;walk()"), "64:-40");
    assert_eq!(
        eval(&mut e, "p.x=1;p.y=0;q=p;count=32;walk()"),
        "4294967296:-24"
    );
    assert_eq!(
        eval(
            &mut e,
            "q={get x(){seen++;return 2}};p.x=p.y=0;walk()+':'+seen"
        ),
        "64:-20:32"
    );
    assert_eq!(eval(&mut e, "p.move=function(){this.x++};walk()"), "96:-20");
}

#[cfg(lumen_x64)]
#[test]
fn counted_stream_replays_once_on_a_late_getter_or_alias() {
    let mut e = counted_engine(
        r#"
        var n=64, stride=2, seen=0, items=new Map(), table={a:{d:2},b:{d:3}};
        for(var j=0;j<n;j++)items.set(j,{key:j%2?'a':'b',age:0});
        var a=new Float32Array(n*stride);
        var p={x:0, update(v,d){this.x=v+d;return this}};
        function tick(){
          for(let j=0;j<n;j++){
            const k=j*stride;
            const item=items.get(j);
            const {d}=table[item.key];
            item.age+=1;
            p.update(a[k],d);
            a[k]=p.x;
            a[k+1]=j;
          }
          return p.x;
        }
        for(var k=0;k<30;k++)tick();
        "#,
        "tick",
    );
    assert_eq!(
        eval(&mut e, "[a[0],a[126],a[127],items.get(0).age].join()"),
        "90,60,63,30"
    );
    assert_eq!(
        eval(
            &mut e,
            r#"
        Object.defineProperty(items.get(63),'key',{get(){seen++;return 'b'},configurable:true});
        [tick(),a[0],items.get(0).age,seen].join()
    "#
        ),
        "63,93,31,1"
    );
    assert_eq!(
        eval(
            &mut e,
            "items.set(63,items.get(0));[tick(),items.get(0).age].join()"
        ),
        "66,33"
    );
    assert_eq!(
        eval(
            &mut e,
            "a=new Float32Array(1);[tick(),a[0],items.get(0).age].join()"
        ),
        "NaN,3,35"
    );
}

#[cfg(lumen_x64)]
#[test]
fn counted_math_memo_rechecks_constants_and_callable() {
    let mut e = counted_engine(
        r#"
        var n=64,base=4;
        function sum(){
          let s=0;
          for(let j=0;j<n;j++)s+=Math.sqrt(base);
          return s;
        }
        for(var k=0;k<20;k++)sum();
    "#,
        "sum",
    );
    assert_eq!(eval(&mut e, "base=9;n=40;sum()"), "120");
    assert_eq!(
        eval(
            &mut e,
            "var seen=0; Math.sqrt=function(){seen++;return 7};sum()+':'+seen"
        ),
        "280:40"
    );
}

#[cfg(lumen_x64)]
#[test]
fn lookup_reductions_observe_late_changes() {
    let mut e = Engine::new();
    e.set_tier(crate::bytecode::Tier::Jit);
    e.set_tier_threshold(1);
    assert_eq!(
        eval(
            &mut e,
            r#"
        var n=64, keys=new Array(n).fill('a'), table={a:{x:1,y:2}}, m=new Map(), seen=0;
        for(var k=0;k<n;k++)m.set(k,{x:1});
        function total(){
            let s=0;
            for(let j=0;j<n;j++){
                const {x,y}=table[keys[j]];
                s+=x*y;
            }
            for(let j=0;j<n;j++)s+=m.get(j).x;
            return s;
        }
        for(var k=0;k<20;k++)if(total()!==192)throw 'bad total';
        keys[63]='b';
        table.b={get x(){seen++;return 4},y:3};
        m.set(62,{get x(){seen++;return 5}});
        total()+":"+seen
    "#
        ),
        "206:2"
    );
    assert_eq!(
        eval(&mut e, "m.get=function(k){return {x:2}};total()"),
        "266"
    );
}

#[cfg(lumen_x64)]
#[test]
fn counted_rechecks_inherited_numeric_inputs_before_committing() {
    let mut e = counted_engine(
        r#"
        var n=35, a={x:0}, p={x:1}, b={x:3};
        function step(){
          for(let j=0;j<n;j++){
            a.x=b.x;
            p.x=p.x+1;
          }
          return a.x;
        }
        for(var j=0;j<20;j++)step();
    "#,
        "step",
    );
    assert_eq!(eval(&mut e, "p.x=1;b=Object.create(p);step()"), "35");
    assert_eq!(eval(&mut e, "step()"), "70");
}

#[cfg(lumen_x64)]
#[test]
fn projected_map_reads_observe_escapes_and_weak_aliases() {
    let mut e = Engine::new();
    e.set_tier(crate::bytecode::Tier::Jit);
    e.set_tier_threshold(1);
    assert_eq!(
        eval(
            &mut e,
            r#"
        var n=64,m=new Map();
        for(var j=0;j<n;j++)m.set(j,{v:j});
        function sum(){let s=0;for(let j=0;j<n;j++)s+=m.get(j).v;return s}
        for(var j=0;j<40;j++)sum();
        var iter=m.values(),a=sum();
        iter.next().value.v=9;
        var b=sum(), w=new WeakRef(m.get(3)), c=sum();
        w.deref().v=8;
        var d=sum();
        m.set(5,{v:0});
        [a,b,c,d,sum()].join()
    "#
        ),
        "2016,2025,2025,2030,2025"
    );
}

#[cfg(lumen_x64)]
#[test]
fn projected_stream_commits_before_escape_and_discards_failed_prefix() {
    let mut e = counted_engine(
        r#"
        var n=71, stride=2, rows=new Map(), states={a:{d:1},b:{d:2}};
        var buf=new Float32Array(n*stride), seen=0;
        for(var j=0;j<n;j++)rows.set(j,{state:j%2?'b':'a',v:j});
        var p={x:0, update(x,d){this.x=x+d;return this}};
        function tick(){
          for(let i=0;i<n;i++){
            const k=i*stride;
            const row=rows.get(i);
            const {d}=states[row.state];
            row.v+=d;
            p.update(buf[k],d);
            buf[k]=p.x;
            buf[k+1]=Math.sqrt(row.v*row.v+1)+Math.sin(row.v)+Math.cos(row.v);
          }
          return p.x;
        }
        for(var j=0;j<30;j++)tick();
    "#,
        "tick",
    );
    assert_eq!(
        eval(
            &mut e,
            r#"
        var result=Array.from(rows.values()).every((r,i)=>{
            const v=i+30*(i%2+1);
            return r.v===v && buf[2*i]===v-i &&
                buf[2*i+1]===Math.fround(Math.sqrt(v*v+1)+Math.sin(v)+Math.cos(v));
        });
        result
    "#
        ),
        "true"
    );
    assert_eq!(
        eval(
            &mut e,
            r#"
        tick();
        Object.defineProperty(rows.get(n-1),'state',{get(){seen++;return 'b'}});
        tick();
        [rows.get(0).v,rows.get(69).v,rows.get(70).v,buf[0],buf[138],buf[140],seen].join()
    "#
        ),
        "32,133,103,32,64,33,1"
    );
}

#[cfg(lumen_x64)]
#[test]
fn packed_trace_preserves_unordered_selects_and_signed_zero() {
    use emit::{Math::*, Node::*};
    if cfg!(windows) || !is_x86_feature_detected!("avx") {
        return;
    }
    let nodes = [
        Input,
        Input,
        Calc(Neg, 0, 0),
        Select(0, 1, 2, 0),
        Calc(Sin, 0, 0),
        Calc(Atan2, 1, 0),
        Select(0, 1, 4, 5),
        Calc(Sin, 6, 6),
        Calc(Cos, 6, 6),
        Calc(Div, 7, 8),
    ];
    let mut batch = emit::batch::Batch::generate(&nodes, [3, 9].into_iter()).unwrap();
    batch.data[0] = [-0., 0., -2., 3.];
    batch.data[1] = [1., f64::NAN, -3., 4.];
    batch.run();
    for j in 0..4 {
        let (x, y) = (batch.data[0][j], batch.data[1][j]);
        assert_eq!(
            batch.data[3][j].to_bits(),
            (if x < y { -x } else { x }).to_bits()
        );
        let a = if x < y { x.sin() } else { y.atan2(x) };
        let expected = a.sin() / a.cos();
        assert!(batch.data[9][j] == expected || (expected.is_nan() && batch.data[9][j].is_nan()));
    }
}
