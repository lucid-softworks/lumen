use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn argument_spread_uses_the_iterator_of_an_array() {
    let source = r#"
        function same(actual, expected) {
            if (actual !== expected) throw new Error(`got ${actual}, expected ${expected}`);
        }
        const join = (...args) => args.join();
        const custom = [1, 2];
        custom[Symbol.iterator] = function* () { yield 7; };
        same(join(...custom), '7');
        same(join(0, ...custom, 9), '0,7,9');
        same({ join }.join(...custom), '7');
        same(new (class { constructor(...args) { this.args = args; } })(...custom).args.join(), '7');
        same(Math.max(...custom), 7);

        class Eights extends Array { *[Symbol.iterator]() { yield 8; } }
        same(join(...Eights.of(1, 2)), '8');

        let reads = 0;
        const accessor = [1, 2];
        Object.defineProperty(accessor, Symbol.iterator, {
            get() { reads++; return Array.prototype.values; },
        });
        same(join(...accessor), '1,2');
        same(reads, 1);

        const broken = [1];
        broken[Symbol.iterator] = null;
        let error;
        try { join(...broken); } catch (e) { error = e; }
        same(error instanceof TypeError, true);

        same(join(...[1, , 3]), '1,,3');
        same(join(...'a\u{1F600}'), 'a,\u{1F600}');
        same(new AggregateError(custom).errors.join(), '7');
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
