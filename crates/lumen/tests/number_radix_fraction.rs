use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn fractions_in_other_radices_stop_at_the_precision_of_the_number() {
    let source = r#"
        function same(actual, expected) {
            if (actual !== expected) throw new Error(`got ${actual}, expected ${expected}`);
        }
        same((0.1).toString(3), '0.0022002200220022002200220022002201');
        same((0.1).toString(16), '0.1999999999999a');
        same((0.5).toString(3), '0.1111111111111111111111111111111112');
        same((1 / 3).toString(3), '0.1');
        same((255.5).toString(16), 'ff.8');
        same((-1.5).toString(2), '-1.1');
        same((2 ** -60).toString(2), '0.' + '0'.repeat(59) + '1');
        same((1e-7).toString(36), '0.000061oezo085tl');
        same((0.000001).toString(36), '0.0001ogs5wo29m8');
        same((0.7).toString(7), '0.4620462046204620461');
        same(Math.PI.toString(16), '3.243f6a8885a3');
        same((123.456).toString(36), '3f.gez4w97ry');
        same((-0.1).toString(5), '-0.0222222222222222222222222');
        same((0.9999999999999999).toString(3), '0.222222222222222222222222222222222');
        same((4503599627370495.5).toString(2), '1'.repeat(52) + '.1');
        same((8 / 9).toString(3), '0.22');
        same((-8 / 9).toString(3), '-0.22');
        same(Number.MIN_VALUE.toString(2), '0.' + '0'.repeat(1073) + '1');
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
