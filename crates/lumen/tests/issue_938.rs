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
fn freeze_during_length_conversion() {
    check(
        r#"let a=[],reads=0,value={valueOf(){reads++;Object.freeze(a);return 0;}}; Reflect.set(a,"length",value)&&reads===2&&!Reflect.set(a,"length",value)&&reads===2&&Reflect.defineProperty(a,"length",{value})&&reads===4"#,
        "true",
    );
}

#[test]
fn freeze_during_increase() {
    check(
        r#"let a=[],v={valueOf(){Object.freeze(a);return 1;}}; !Reflect.set(a,"length",v)&&a.length===0&&!Object.getOwnPropertyDescriptor(a,"length").writable"#,
        "true",
    );
}
