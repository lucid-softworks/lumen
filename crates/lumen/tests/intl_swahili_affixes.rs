#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn swahili_currency_and_unit_affixes() {
    let script = r#"
        function same(actual, expected) {
            if (actual !== expected) throw new Error(actual + ' != ' + expected);
        }
        function check(value, options, expected, kinds) {
            const nf = new Intl.NumberFormat('sw', options);
            const parts = nf.formatToParts(value);
            same(nf.format(value), expected);
            same(parts.map(p => p.value).join(''), expected);
            same(parts.map(p => p.type).join(), kinds);
        }
        const money = {style: 'currency', currency: 'USD'};
        check(12, money, 'US$\u00a012.00', 'currency,literal,integer,decimal,fraction');
        check(-12, {...money, currencySign:'accounting'}, '-US$\u00a012.00',
              'minusSign,currency,literal,integer,decimal,fraction');
        check(12, {...money, currencyDisplay:'code'}, 'USD\u00a012.00',
              'currency,literal,integer,decimal,fraction');
        check(0, {...money, notation:'compact'}, 'US$\u00a00', 'currency,literal,integer');
        const meters = {style: 'unit', unit: 'meter', unitDisplay:'long', notation:'compact'};
        check(1000, meters, 'mita elfu\u00a01', 'unit,literal,compact,literal,integer');
        check(-1500, meters, 'mita elfu\u00a0-1.5',
              'unit,literal,compact,literal,minusSign,integer,decimal,fraction');
        check(NaN, meters, 'mita NaN', 'unit,literal,nan');
        check(Infinity, meters, 'mita ∞', 'unit,literal,infinity');
        check(1000, {notation:'compact',minimumFractionDigits:1}, 'elfu\u00a01.0',
              'compact,literal,integer,decimal,fraction');
        const percent = {style:'unit', unit:'percent', unitDisplay:'short'};
        check(2, percent, '2%', 'integer,unit');
        check(2, {...percent, notation:'compact'}, 'asilimia 2', 'unit,literal,integer');
        const years = {style:'unit', unit:'year', unitDisplay:'long'};
        check(1, years, 'mwaka 1', 'unit,literal,integer');
        check(1.02, {...years, maximumFractionDigits:0}, 'mwaka 1', 'unit,literal,integer');
        check(1, {...years, minimumFractionDigits:1}, 'miaka 1.0',
              'unit,literal,integer,decimal,fraction');
        check(1000, {...years, notation:'compact'}, 'miaka elfu\u00a01',
              'unit,literal,compact,literal,integer');
        // The parts use the same pattern as format, even when scaling can change the plural.
        const english = new Intl.NumberFormat('en', meters);
        same(english.formatToParts(1000).map(p => p.value).join(''), english.format(1000));
        'passed'
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(script, false).unwrap() {
            Completion::Value(value) => assert_eq!(value, "passed", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}
