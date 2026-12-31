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
fn missing_last_duplicate() {
    check(
        r#"function f(a,a) { a=9; return arguments[0]; } String(f(1))"#,
        "1",
    );
}

#[test]
fn supplied_last_duplicate() {
    check(
        r#"function f(a,a) { arguments[0]=7; arguments[1]=8; return [a,arguments[0],arguments[1]].join(","); } f(1,2)"#,
        "8,7,8",
    );
}
