#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

/// Expected parts are Node's.
#[test]
fn format_to_parts_tells_an_exponent_from_a_letter_e() {
    let source = r#"
        const failures = [];
        const check = (locale, options, value, expected) => {
            const f = new Intl.NumberFormat(locale, options);
            const parts = f.formatToParts(value);
            const got = parts.map(p => p.type + ':' + p.value).join('|').replaceAll('\u00a0', '_');
            if (got !== expected) failures.push(got + ' should be ' + expected);
            if (parts.map(p => p.value).join('') !== f.format(value)) failures.push('text ' + got);
        };
        const code = c => ({ style: 'currency', currency: c, currencyDisplay: 'code' });
        const scientific = { notation: 'scientific' };

        check('en', code('EUR'), 5, 'currency:EUR|literal:_|integer:5|decimal:.|fraction:00');
        check('en', code('SEK'), -12345,
            'minusSign:-|currency:SEK|literal:_|integer:12|group:,|integer:345|decimal:.|fraction:00');
        check('en', { ...code('SEK'), currencySign: 'accounting' }, -5,
            'literal:(|currency:SEK|literal:_|integer:5|decimal:.|fraction:00|literal:)');
        check('en', { ...code('EUR'), ...scientific }, 0.00012,
            'currency:EUR|literal:_|integer:1|decimal:.|fraction:2|' +
            'exponentSeparator:E|exponentMinusSign:-|exponentInteger:4');

        // An affix after the exponent is not part of it.
        check('de', { style: 'currency', currency: 'EUR', ...scientific }, 12345,
            'integer:1|decimal:,|fraction:235|exponentSeparator:E|exponentInteger:4|literal:_|currency:€');
        check('en', { style: 'percent', ...scientific }, 5,
            'integer:5|exponentSeparator:E|exponentInteger:2|percentSign:%');
        check('en', { style: 'unit', unit: 'meter', notation: 'engineering' }, 0.00012,
            'integer:120|exponentSeparator:E|exponentMinusSign:-|exponentInteger:6|literal: |unit:m');
        check('en', scientific, -12345,
            'minusSign:-|integer:1|decimal:.|fraction:235|exponentSeparator:E|exponentInteger:4');
        failures.join('\n') || 'passed'
    "#;

    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        match engine.eval(source, false).unwrap() {
            Completion::Value(value) => assert_eq!(value, "passed", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}
