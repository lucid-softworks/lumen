use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn group_by_calls_the_callback_for_each_step_and_closes_the_iterator() {
    let source = r#"
        function same(actual, expected) {
            if (actual !== expected) throw new Error(`got ${actual}, expected ${expected}`);
        }
        let log;
        function numbers(count) {
            log = [];
            let n = 0;
            return {
                [Symbol.iterator]() { return this; },
                next() { log.push('next'); return { value: ++n, done: n > count }; },
                return() { log.push('return'); return {}; },
            };
        }
        for (const type of [Map, Object]) {
            type.groupBy(numbers(2), (value, index) => log.push(`${value}:${index}`));
            same(log.join(), 'next,1:0,next,2:1,next');

            let error;
            try { type.groupBy(numbers(Infinity), () => { throw 'callback'; }); }
            catch (e) { error = e; }
            same(error, 'callback');
            same(log.join(), 'next,return');

            const growing = [1];
            type.groupBy(growing, value => { if (value < 3) growing.push(value + 1); });
            same(growing.join(), '1,2,3');
        }

        let error;
        try { Object.groupBy(numbers(2), () => ({ toString() { throw 'key'; } })); }
        catch (e) { error = e; }
        same(error, 'key');
        same(log.join(), 'next,return');

        same(Object.groupBy([1, 2, 3], n => n % 2 ? 'odd' : 'even').odd.join(), '1,3');
        same(Map.groupBy('aba', c => c).get('a').join(), 'a,a');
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
