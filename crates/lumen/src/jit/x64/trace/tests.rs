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
