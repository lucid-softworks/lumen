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
