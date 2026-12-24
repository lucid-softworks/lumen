use lumen::{bytecode::Tier, Completion, Engine};

fn check_tiers(source: &str) {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(source, false).unwrap() {
            Completion::Value(v) => assert_eq!(v, "ok", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}

#[test]
fn scales_before_squaring() {
    check_tiers(
        r#"
        function check(ok, label) { if (!ok) throw Error(label); }
        check(Math.hypot(1, 1e300) === 1e300, 'mixed magnitudes');
        check(Math.abs(Math.hypot(3e200, -4e200) / 5e200 - 1) <= Number.EPSILON, 'large');
        check(Math.abs(Math.hypot(1e-200, 1e-200) / 1e-200 - Math.SQRT2) <= Number.EPSILON, 'tiny');
        const m = Number.MIN_VALUE;
        check(Math.hypot(m, m, m) === 2 * m, 'subnormal inputs and result');
        // The exact norm rounds to 1.7976931348623131e308; allow one ulp in either order.
        const a = 1.7976931348623095e308;
        const small = Array(32).fill(2e300);
        for (const result of [Math.hypot(a, ...small), Math.hypot(...small, a)]) {
            check(Math.abs(result - 1.7976931348623131e308) <= 2 ** 971, 'finite near overflow');
        }
        check(Math.hypot(Number.MAX_VALUE, Number.MAX_VALUE) === Infinity, 'true overflow');
        check(Object.is(Math.hypot(), 0) && Object.is(Math.hypot(-0, -0), 0), 'positive zero');
        'ok'
    "#,
    );
}

#[test]
fn coerces_before_handling_nonfinite_values() {
    check_tiers(
        r#"
        let seen = '';
        const sentinel = {};
        function operand(key, x) {
            return {valueOf() { seen += key; if (x === sentinel) throw x; return x; }};
        }
        let caught = false;
        try {
            Math.hypot(operand('a', NaN), operand('b', Infinity),
                       operand('c', sentinel), operand('d', 1));
        } catch (e) { caught = e === sentinel; }
        if (!caught || seen !== 'abc') throw Error('coercion order: ' + seen);
        if (Math.hypot(NaN, -Infinity) !== Infinity) throw Error('infinity must win');
        'ok'
    "#,
    );
}
