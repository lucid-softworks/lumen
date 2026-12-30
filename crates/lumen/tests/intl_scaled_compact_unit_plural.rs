#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

/// Compact and scientific unit values with a nonzero scale/exponent must not select the
/// singular `one` pattern (e.g. `1K meters`, `1 k mètres`, `1 mil metros`, Arabic `1 ألف متر`).
#[test]
fn scaled_compact_and_scientific_units_use_other_plural() {
    let source = r#"
        function same(actual, expected) {
            if (actual !== expected) throw Error('expected ' + expected + ', got ' + actual);
        }
        const cases = [
            ['en', '1K meters', '1 meter'],
            ['fr', '1\u00a0k\u00a0mètres', '1\u00a0mètre'],
            ['es', '1\u00a0mil metros', '1 metro'],
        ];
        for (const [loc, want1000, want1] of cases) {
            const nf = new Intl.NumberFormat(loc, {
                style: 'unit',
                unit: 'meter',
                unitDisplay: 'long',
                notation: 'compact',
            });
            same(nf.format(1000), want1000);
            same(nf.format(1), want1);
        }
        const enSci = new Intl.NumberFormat('en', {
            style: 'unit',
            unit: 'meter',
            unitDisplay: 'long',
            notation: 'scientific',
        });
        same(enSci.format(1000), '1E3 meters');
        same(enSci.format(1), '1E0 meter');

        const arCompact = new Intl.NumberFormat('ar', {
            style: 'unit',
            unit: 'meter',
            unitDisplay: 'long',
            notation: 'compact',
        });
        same(arCompact.format(1000), '1\u00a0ألف متر');
        same(arCompact.format(1), 'متر');

        const daSci = new Intl.NumberFormat('da', {
            style: 'unit',
            unit: 'hour',
            unitDisplay: 'long',
            notation: 'scientific',
        });
        same(daSci.format(0.1), '1E-1 time');
        same(daSci.format(1000), '1E3 timer');
        'ok'
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(source, false).unwrap() {
            Completion::Value(value) => assert_eq!(value, "ok", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}
