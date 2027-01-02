use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn math_max_preserves_signed_zero_and_ordered_coercions() {
    let source = r#"
        function same(actual, expected) {
            if (!Object.is(actual, expected)) throw new Error('unexpected Math.max result');
        }
        function max(...args) { return Math.max(...args); }

        const numbers = [-Infinity, -3, -1, -0, +0, 0.25, 5, Infinity, NaN];
        for (const a of numbers) for (const b of numbers) for (const c of numbers) {
            let highest = -Infinity;
            for (const n of [a, b, c]) {
                if (n > highest || Object.is(n, +0) && Object.is(highest, -0)) highest = n;
            }
            same(max(a, b, c), [a, b, c].some(Number.isNaN) ? NaN : highest);
        }
        for (const a of numbers) for (const b of numbers) {
            same(Math.max(a, b), max(a, b, -Infinity));
        }
        same(max(), -Infinity);
        same(max(-0), -0);
        same(max(-1, -0, -0), -0);

        const events = [];
        const number = (label, value) => ({ valueOf() { events.push(label); return value; } });
        same(max(number('a', NaN), number('b', Infinity), number('c', 1)), NaN);
        same(events.join(''), 'abc');
        events.length = 0;

        const sentinel = {};
        const throwing = { valueOf() { events.push('throw'); throw sentinel; } };
        let caught = false;
        try {
            max(number('a', NaN), throwing, number('c', 1));
        } catch (error) {
            same(error, sentinel);
            caught = true;
        }
        same(caught, true);
        same(events.join(','), 'a,throw');

        let state = 1;
        const first = { valueOf() { state = 9; return max(1, 2); } };
        const second = { valueOf() { return state; } };
        same(max(first, second), 9);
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
