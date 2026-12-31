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
fn bound_function_has_instance_uses_target_hook() {
    check(
        r#"
        function C() {}
        const b = C.bind(null);
        let order = 0;
        Reflect.defineProperty(C, Symbol.hasInstance, {
            get() {
                if (this !== C) throw 1;
                order = 1;
                return function(x) {
                    if (this !== C) throw 2;
                    order = order * 10 + x;
                    return 1;
                };
            },
        });
        b[Symbol.hasInstance](3) && order === 13
        "#,
        "true",
    );
}

#[test]
fn instanceof_bound_function_uses_target_hook() {
    check(
        r#"
        function C() {}
        const b = C.bind(null);
        let seen = "";
        Reflect.defineProperty(C, Symbol.hasInstance, {
            get() { seen += "g"; return function(x) { seen += x; return x === 7; }; },
        });
        (7 instanceof b) && !(8 instanceof b) && seen === "g7g8"
        "#,
        "true",
    );
}

#[test]
fn instanceof_nested_bound_function_uses_target_hook() {
    check(
        r#"
        function C() {}
        const b = C.bind(null).bind(null);
        let seen = 0;
        Reflect.defineProperty(C, Symbol.hasInstance, {
            get() { seen++; return function() { return true; }; },
        });
        ({} instanceof b) && seen === 1
        "#,
        "true",
    );
}
