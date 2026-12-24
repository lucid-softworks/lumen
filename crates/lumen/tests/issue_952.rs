use lumen::{bytecode::Tier, Completion, Engine};

fn check(source: &str, expected: &str) {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(source, false).expect("parse") {
            Completion::Value(v) => assert_eq!(v, expected, "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}

#[test]
fn nested_proxy_key_order() {
    check(
        r#"let log="",inner=new Proxy({x:2},{ownKeys(){log+="i";return ["x"];}}),outer=new Proxy(inner,{ownKeys(){log+="o";return ["y","x"];}}); Object.values(outer)[0]===2&&log==="oi""#,
        "true",
    );
}

#[test]
fn nested_proxy_nonconfigurable() {
    check(
        r#"let t={};Object.defineProperty(t,"x",{value:1,configurable:false});let p=new Proxy(new Proxy(t,{}),{ownKeys(){return [];}}); try{Reflect.ownKeys(p);false}catch(e){e.name==="TypeError"}"#,
        "true",
    );
}

#[test]
fn ordinary_enum_order() {
    check(
        r#"let log="",p=new Proxy({x:1,y:2},{ownKeys(){log+="k";return ["x","y"];},getOwnPropertyDescriptor(t,k){log+=k;return Reflect.getOwnPropertyDescriptor(t,k);},get(t,k){log+=k.toUpperCase();return t[k];}}); Object.values(p).join(",")==="1,2"&&log==="kxXyY""#,
        "true",
    );
}
