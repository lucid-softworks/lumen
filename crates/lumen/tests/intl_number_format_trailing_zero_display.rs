#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

/// Expected values are Node's.
#[test]
fn strip_if_integer_drops_the_fraction_of_a_whole_number() {
    let source = r#"
        const failures = [];
        const strip = { trailingZeroDisplay: 'stripIfInteger' };
        const text = parts => parts.map(p => p.value).join('');
        const check = (locale, options, value, expected) => {
            const f = new Intl.NumberFormat(locale, { ...strip, ...options });
            const got = f.format(value).replaceAll('\u00a0', '_');
            if (got !== expected) failures.push(`${got} should be ${expected}`);
            if (text(f.formatToParts(value)) !== f.format(value)) failures.push(`parts of ${got}`);
        };
        const two = { minimumFractionDigits: 2 };
        const exactlyTwo = { minimumFractionDigits: 2, maximumFractionDigits: 2 };
        const usd = { style: 'currency', currency: 'USD' };

        check('en', two, 5, '5');
        check('en', two, -5, '-5');
        check('en', two, -0, '-0');
        check('en', two, 1e21, '1,000,000,000,000,000,000,000');
        check('en', two, 12345678901234567890n, '12,345,678,901,234,567,890');
        check('en', two, '7.0000', '7');
        check('en', { ...two, minimumIntegerDigits: 3 }, 5, '005');
        check('hi-u-nu-deva', two, 5, '५');

        // The number is tested after rounding.
        check('en', exactlyTwo, 4.999, '5');
        check('en', exactlyTwo, 0.001, '0');
        check('en', { ...exactlyTwo, signDisplay: 'exceptZero' }, -0.001, '0');
        check('en', { ...exactlyTwo, roundingIncrement: 5 }, 1.02, '1');

        // A fraction that is not zero keeps its trailing zeros.
        check('en', two, 1.5, '1.50');
        check('en', two, 4.999, '4.999');
        check('en-US', usd, 1234.5, '$1,234.50');
        check('en', { minimumSignificantDigits: 3 }, 5.5, '5.50');

        check('en', { minimumSignificantDigits: 3 }, 5, '5');
        check('en', { minimumSignificantDigits: 3 }, 0, '0');
        for (const roundingPriority of ['morePrecision', 'lessPrecision'])
            check('en', { ...two, minimumSignificantDigits: 3, roundingPriority }, 5, '5');

        check('en-US', usd, 1234, '$1,234');
        check('en-US', { ...usd, currencySign: 'accounting' }, -5, '($5)');
        check('de', { style: 'currency', currency: 'EUR' }, 1234, '1.234_€');
        check('en', { style: 'percent', minimumFractionDigits: 1 }, 0.5, '50%');
        check('en', { style: 'unit', unit: 'kilometer', minimumFractionDigits: 1 }, 5, '5 km');
        check('en', { notation: 'compact', minimumFractionDigits: 1 }, 1000, '1K');
        check('en', { notation: 'compact', minimumFractionDigits: 1 }, 1200, '1.2K');
        check('en', { ...exactlyTwo, notation: 'compact' }, 999999, '1M');
        check('en', { ...two, notation: 'scientific' }, 1000, '1E3');
        check('en', { ...two, notation: 'engineering' }, 12000, '12E3');

        const equal = (got, expected) => {
            if (got !== expected) failures.push(`${got} should be ${expected}`);
        };
        const types = parts => parts.map(p => `${p.type}:${p.value}`).join('|');
        const dollars = new Intl.NumberFormat('en-US', { ...usd, ...strip });
        equal(types(dollars.formatToParts(5)), 'currency:$|integer:5');
        equal(dollars.formatRange(3, 5), '$3 – $5');
        const rounded = new Intl.NumberFormat('en', { ...exactlyTwo, ...strip });
        equal(rounded.formatRange(3, 5.5), '3–5.50');
        equal(rounded.formatRange(4.999, 5), '~5');
        equal(types(rounded.formatRangeToParts(3, 5.5)),
            'integer:3|literal:–|integer:5|decimal:.|fraction:50');
        equal((5).toLocaleString('en', { ...two, ...strip }), '5');
        equal((5n).toLocaleString('en', { ...two, ...strip }), '5');

        // The option does not change the reported digit counts, and "auto" keeps the zeros.
        const resolved = dollars.resolvedOptions();
        equal(resolved.minimumFractionDigits, 2);
        equal(resolved.maximumFractionDigits, 2);
        equal(resolved.trailingZeroDisplay, 'stripIfInteger');
        equal(new Intl.NumberFormat('en-US', usd).format(5), '$5.00');
        equal((5).toLocaleString('en', { ...two, trailingZeroDisplay: 'auto' }), '5.00');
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
