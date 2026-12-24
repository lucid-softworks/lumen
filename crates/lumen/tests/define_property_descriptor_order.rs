use lumen::{bytecode::Tier, Completion, Engine};

// ToPropertyDescriptor runs before [[DefineOwnProperty]], so getters on the descriptor can still
// change what the define operation finds.
#[test]
fn define_property_reads_the_descriptor_before_the_proxy() {
    let source = r#"
        function same(actual, expected, label) {
            if (actual !== expected) throw new Error(label + ': got ' + actual + ', expected ' + expected);
        }
        function thrownBy(run) {
            try { run(); } catch (error) { return error; }
            return 'no error';
        }
        function check(name, define) {
            let reads = 0;
            const revoked = Proxy.revocable({}, { defineProperty() { throw 'trap ran'; } });
            const error = thrownBy(() => define(revoked.proxy, 'key', {
                get value() { reads++; revoked.revoke(); return 1; },
            }));
            same(reads, 1, name + ' reads');
            same(error instanceof TypeError, true, name + ' revoked while reading');

            const early = Proxy.revocable({}, {});
            early.revoke();
            same(thrownBy(() => define(early.proxy, 'key', { get value() { throw 'read first'; } })),
                'read first', name + ' already revoked');

            const events = [];
            const handler = { get defineProperty() { events.push('trap'); } };
            const target = {};
            define(new Proxy(new Proxy(target, handler), handler), 'key', {
                get value() { events.push('value'); return 2; },
            });
            same(events.join(), 'value,trap,trap', name + ' nested proxies');
            same(target.key, 2, name + ' forwarded value');

            let received;
            define(new Proxy({}, { defineProperty(t, k, d) { received = d; return true; } }), 'key', {
                value: undefined, enumerable: 1,
            });
            same(Object.keys(received).join(), 'value,enumerable', name + ' trap descriptor');
            same(received.enumerable, true, name + ' converted field');
        }
        check('Reflect.defineProperty', Reflect.defineProperty);
        check('Object.defineProperty', Object.defineProperty);
        const refusing = new Proxy({}, { defineProperty() { return false; } });
        same(Reflect.defineProperty(refusing, 'key', {}), false, 'Reflect result');
        same(thrownBy(() => Object.defineProperty(refusing, 'key', {})) instanceof TypeError, true, 'Object result');
        same(thrownBy(() => Object.defineProperty(Object.freeze({}), 'key', {})) instanceof TypeError, true, 'frozen');
        'passed';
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
