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
fn boxed_with_receiver() {
    check(
        r#"let first,second; with ("xy") { first=valueOf(); second=length; } first==="xy" && second===2"#,
        "true",
    );
}

#[test]
fn boxed_number_and_boolean() {
    check(
        r#"let a,b; with (3) { a=valueOf(); } with (true) { b=valueOf(); } a===3 && b===true"#,
        "true",
    );
}
