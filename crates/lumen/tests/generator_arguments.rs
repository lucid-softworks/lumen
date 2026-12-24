use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn generators_keep_their_arguments_object() {
    let source = r#"
        function same(actual, expected) {
            if (actual !== expected) throw new Error(`got ${actual}, expected ${expected}`);
        }
        function* sloppy() { yield arguments.length; yield arguments[1]; }
        same([...sloppy(1, 2)].join(), '2,2');

        function* strict(a) { 'use strict'; a = 9; yield arguments[0]; yield a; }
        same([...strict(1)].join(), '1,9');

        class C {
            *method(a) { yield arguments.length + a; }
            static *all() { yield* arguments; }
        }
        same(new C().method(1, 2).next().value, 3);
        same([...C.all('x', 'y')].join(), 'x,y');

        // Each generator keeps its own object across suspension.
        function* held() { yield arguments[0]; arguments[0]++; yield arguments[0]; }
        const first = held(1), second = held(10);
        same([first, second, first, second].map(g => g.next().value).join(), '1,10,2,11');

        function* mapped(a) { a = 5; yield arguments[0]; }
        same(mapped(1).next().value, 5);
        'passed'
    "#;

    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        // Run cold on the interpreter first, then compiled from the first call.
        for threshold in [u32::MAX, 0] {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(threshold);
            match engine.eval(source, false).unwrap() {
                Completion::Value(value) => assert_eq!(value, "passed", "{tier:?} {threshold}"),
                Completion::Throw { name, message } => {
                    panic!("{tier:?} {threshold}: {name}: {message}")
                }
            }
        }
    }
}
