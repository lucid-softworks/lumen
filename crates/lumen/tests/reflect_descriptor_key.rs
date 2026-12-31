use lumen::{bytecode::Tier, Completion, Engine};

// Reflect.getOwnPropertyDescriptor converts its key once, after checking the target.
#[test]
fn reflect_get_own_property_descriptor_converts_the_key_once() {
    let source = r#"
        function same(actual, expected, label) {
            if (actual !== expected) throw new Error(label + ': got ' + actual + ', expected ' + expected);
        }
        // Each conversion yields the next name, so a second one would read the wrong property.
        function changingKey(...names) {
            const key = { conversions: 0, toString() { return names[key.conversions++]; } };
            return key;
        }
        function describe(target) {
            const key = changingKey('a', 'b');
            const descriptor = Reflect.getOwnPropertyDescriptor(target, key);
            return descriptor.value + ':' + key.conversions;
        }
        function throwsLater() {
            let conversions = 0;
            const key = { toString() { if (conversions++) throw new Error('converted twice'); return 'a'; } };
            return Reflect.getOwnPropertyDescriptor({ a: 1 }, key).value;
        }
        function symbolKey() {
            const symbol = Symbol('s');
            let conversions = 0;
            const key = { [Symbol.toPrimitive](hint) { conversions++; return hint === 'string' ? symbol : 'a'; } };
            return Reflect.getOwnPropertyDescriptor({ [symbol]: 1 }, key).value + ':' + conversions;
        }
        function proxyKey() {
            const seen = [];
            const proxy = new Proxy({ a: 1, b: 2 }, {
                getOwnPropertyDescriptor(target, name) { seen.push(name); return Reflect.getOwnPropertyDescriptor(target, name); },
            });
            return describe(proxy) + ':' + seen.join(',');
        }
        function primitiveTarget() {
            const key = changingKey('a', 'b');
            try { Reflect.getOwnPropertyDescriptor(1, key); } catch (error) { return error.name + ':' + key.conversions; }
        }

        for (let i = 0; i < 3; i++) {
            same(describe({ a: 1, b: 2 }), '1:1', 'object');
            same(describe(Object.assign([], { a: 1, b: 2 })), '1:1', 'array');
            same(throwsLater(), 1, 'second conversion throws');
            same(symbolKey(), '1:1', 'symbol');
            same(proxyKey(), '1:1:a', 'proxy');
            same(primitiveTarget(), 'TypeError:0', 'primitive target');
        }
        'passed'
    "#;

    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(source, false).unwrap() {
            Completion::Value(value) => assert_eq!(value, "passed", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}
