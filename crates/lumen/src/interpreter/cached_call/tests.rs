use super::*;
use crate::{bytecode::Tier, execution::ExecutionControl, Completion, Engine};
use std::cell::Cell;

thread_local! {
    pub(super) static HITS: Cell<usize> = const { Cell::new(0) };
}

fn engine() -> Engine {
    let mut e = Engine::new();
    e.interp.set_execution_control(ExecutionControl::default());
    e.set_tier(Tier::Jit);
    e.set_tier_threshold(0);
    e
}

fn eval(e: &mut Engine, src: &str) -> String {
    match e.eval(src, false).unwrap() {
        Completion::Value(v) => v,
        Completion::Throw { name, message } => panic!("{name}: {message}"),
    }
}

fn install(e: &mut Engine, name: &str, f: Rc<crate::value::NativeClosure>) {
    let i = &mut e.interp;
    let callback = i.new_native_fn(name, 1, f);
    assert!(i.member_set(&i.global_this(), name, callback).is_ok());
}

#[test]
fn hits_follow_live_callbacks_receivers_and_proxy_traps() {
    let mut e = engine();
    for (name, offset) in [("first", 1.), ("second", 2.)] {
        install(
            &mut e,
            name,
            Rc::new(move |i, this, args| {
                let Value::Num(x) = i.member_get(&this, "x")? else {
                    return Err(Value::Undefined);
                };
                let [Value::Num(y)] = args else {
                    return Err(Value::Undefined);
                };
                Ok(Value::Num(x + y + offset))
            }),
        );
    }
    eval(
        &mut e,
        "var other=$262.createRealm(), obj={x:10, f:first}; function run(o,n){return o.f(n)}",
    );
    HITS.set(0);
    assert_eq!(
        eval(&mut e, "for(let n=0;n<50;n++) run(obj,n); run(obj,5)"),
        "16"
    );
    assert!(HITS.get() > 0);
    assert_eq!(
        eval(
            &mut e,
            r#"
        obj.f=second;
        let sum=run(obj,5)+run({x:20,f:first},5);
        let traps=0, p=Proxy.revocable(first,{apply(){traps++;return 4}});
        obj.f=p.proxy;
        sum+=run(obj,0);
        p.revoke();
        try { run(obj,0) } catch(e) { if(e instanceof TypeError) sum+=100; }
        sum+":"+traps
    "#
        ),
        "147:1"
    );
}

#[test]
fn warmed_native_rechecks_prototype_and_foreign_eval() {
    let mut e = engine();
    let i = &mut e.interp;
    i.def_method(&i.global, "bare", 0, |i, _, _| Ok(i.global_this()));
    install(&mut e, "wrapped", Rc::new(|i, _, _| Ok(i.global_this())));
    eval(
        &mut e,
        r#"
        function call(f){return f("marker")}
        for(let n=0;n<50;n++){ call(bare); call(wrapped); }
        var child=$262.createRealm(), foreign=child.global;
        child.evalScript("var marker = 'child'");
        var marker="parent";
    "#,
    );
    assert_eq!(
        eval(
            &mut e,
            r#"
        for (let f of [bare,wrapped]) {
            if(call(f)!==globalThis) throw "local";
            Object.setPrototypeOf(f,foreign.Function.prototype);
            if(call(f)!==foreign) throw "foreign";
            Object.setPrototypeOf(f,Function.prototype);
            if(call(f)!==globalThis) throw "restored";
        }
        Object.setPrototypeOf(foreign.eval,Function.prototype);
        call(foreign.eval)
    "#
        ),
        "child"
    );
}

#[test]
fn callbacks_can_reenter_collect_throw_and_release_captures() {
    let mut e = engine();
    let count = Rc::new(Cell::new(0));
    let weak = Rc::downgrade(&count);
    install(
        &mut e,
        "host",
        Rc::new(move |i, _, a| {
            if i.constructing || !matches!(i.new_target, Value::Undefined) {
                return Err(Value::str("unexpected constructor state"));
            }
            count.set(count.get() + 1);
            i.collect_garbage_for_host();
            i.invoke(a[0].clone(), Value::Undefined, &[])
        }),
    );
    assert_eq!(
        eval(
            &mut e,
            r#"
        var other=$262.createRealm();
        function run(cb){ return host(cb) }
        function C(){ this.value=run(()=>run(()=>42)); this.ok=new.target===C; }
        for(let n=0;n<5;n++)run(()=>0);
        var result=new C(), error={};
        try {run(()=>{throw error})} catch(e) {result.caught=e===error}
        [result.value,result.ok,result.caught].join(',')
    "#
        ),
        "42,true,true"
    );
    assert_eq!(weak.upgrade().unwrap().get(), 8);
    eval(&mut e, "host=null");
    e.interp.gc_collect();
    assert!(weak.upgrade().is_none());
}

#[test]
fn cancellation_during_cached_callback_cannot_be_caught() {
    let mut e = engine();
    let control = e.interp.execution_control.clone().unwrap();
    let calls = Rc::new(Cell::new(0));
    let counter = calls.clone();
    install(
        &mut e,
        "stop",
        Rc::new(move |_, _, _| {
            counter.set(counter.get() + 1);
            if counter.get() == 40 {
                control.cancel();
            }
            Ok(Value::Undefined)
        }),
    );
    HITS.set(0);
    let result = e
        .eval(
            r#"
        var other=$262.createRealm();
        function run(f){ for(let n=0;n<60;n++){ try { f() } catch(e) { f() } } }
        run(stop)
    "#,
            false,
        )
        .unwrap();
    assert!(matches!(result, Completion::Throw { .. }));
    assert!(e.interp.execution_cancelled());
    assert_eq!(calls.get(), 40);
    assert!(HITS.get() > 0);
}
