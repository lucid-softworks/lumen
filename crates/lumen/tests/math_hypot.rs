use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn hypot_does_not_overflow_or_underflow() {
    let source = r#"
        function same(actual, expected, label) {
            if (!Object.is(actual, expected)) throw new Error(label + ': got ' + actual + ', expected ' + expected);
        }
        same(Math.hypot(1, 1e300), 1e300, 'large');
        same(Math.hypot(-1e300), 1e300, 'large negative');
        same(Math.abs(Math.hypot(3e200, 4e200) / 5e200 - 1) < 1e-15, true, 'large triangle');
        same(Math.hypot(Number.MAX_VALUE, 0), Number.MAX_VALUE, 'largest');
        same(Math.hypot(Number.MAX_VALUE, Number.MAX_VALUE), Infinity, 'result out of range');
        same(Math.hypot(1e-200), 1e-200, 'small');
        same(Math.hypot(Number.MIN_VALUE), Number.MIN_VALUE, 'smallest');
        same(Math.hypot(3e-320, 4e-320), 5e-320, 'subnormal triangle');
        const near = 1.7976931348623095e308, others = Array(32).fill(2e300);
        same(Math.hypot(near, ...others), Math.hypot(...others, near), 'order');
        same(Number.isFinite(Math.hypot(near, ...others)), true, 'close to the largest');
        same(Math.hypot(1e200, 1, 1e-200), 1e200, 'three sizes');
        same(Math.hypot(1, 1e-200), 1, 'ordinary and small');
        same(Math.hypot(3, 4), 5, 'triangle');
        same(Math.hypot(), 0, 'no arguments');
        same(Math.hypot(-0, -0), 0, 'zeros');
        same(Math.hypot(NaN, 1e300, -Infinity), Infinity, 'infinity wins');
        same(Math.hypot(NaN, 1e300), NaN, 'NaN');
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
