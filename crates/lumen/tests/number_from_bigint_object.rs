use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn number_converts_objects_whose_primitive_is_a_bigint() {
    let source = r#"
        function same(actual, expected) {
            if (!Object.is(actual, expected)) throw new Error(`got ${actual}, expected ${expected}`);
        }
        let hints = [];
        const viaValueOf = { valueOf() { return 42n; } };
        const viaHook = { [Symbol.toPrimitive](hint) { hints.push(hint); return -7n; } };

        same(Number(viaValueOf), 42);
        same(Number(viaHook), -7);
        same(hints.join(), 'number');
        same(Number(Object(2n ** 64n)), 2 ** 64);

        const boxed = new Number(viaValueOf);
        same(typeof boxed, 'object');
        same(boxed.valueOf(), 42);

        same(Number({ valueOf() { return '12'; } }), 12);
        same(Number({}), NaN);

        // Implicit conversions still reject a BigInt.
        for (const convert of [() => +viaValueOf, () => Math.abs(viaValueOf), () => isNaN(viaValueOf)]) {
            let error;
            try { convert(); } catch (e) { error = e; }
            same(error instanceof TypeError, true);
        }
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
