use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn delete_in_with_uses_the_delete_method_of_the_object() {
    let source = r#"
        function same(actual, expected) {
            if (actual !== expected) throw new Error(`got ${actual}, expected ${expected}`);
        }
        function remove(scope) { with (scope) { return delete x; } }

        const keys = [];
        const target = { x: 1 };
        same(remove(new Proxy(target, {
            deleteProperty(object, key) { keys.push(key); return delete object[key]; },
        })), true);
        same(keys.join(), 'x');
        same('x' in target, false);

        const kept = { x: 1 };
        same(remove(new Proxy(kept, { deleteProperty: () => false })), false);
        same(kept.x, 1);

        const forwarded = { x: 1 };
        same(remove(new Proxy(forwarded, {})), true);
        same('x' in forwarded, false);

        let error;
        try {
            remove(new Proxy(Object.freeze({ x: 1 }), { deleteProperty: () => true }));
        } catch (e) { error = e; }
        same(error instanceof TypeError, true);

        const plain = { x: 1 };
        same(remove(plain), true);
        same('x' in plain, false);
        same(remove(Object.freeze({ x: 1 })), false);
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
