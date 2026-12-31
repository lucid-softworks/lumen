#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

/// The category is that of the number as it is rounded and printed. A decimal string keeps its
/// digits, so the decimal-string cases below follow ECMA-402, where Node reads the string as a Number.
#[test]
fn plural_rules_round_before_selecting() {
    let source = r#"
        const failures = [];
        const check = (locale, options, value, expected) => {
            let got;
            try {
                got = new Intl.PluralRules(locale, options).select(value);
            } catch (e) {
                got = 'ERR:' + e.name;
            }
            if (got !== expected)
                failures.push(`${locale} ${JSON.stringify(options)} ${String(value)}: got ${got}, expected ${expected}`);
        };
        const whole = { maximumFractionDigits: 0 };
        const ceil = { maximumFractionDigits: 0, roundingMode: 'ceil' };
        const floor = { maximumFractionDigits: 0, roundingMode: 'floor' };

        // Numbers round before they are selected.
        check('en', whole, 1.2, 'one');
        check('en', whole, 1.5, 'other');
        check('en', whole, 0.6, 'one');
        check('en', whole, 0.4, 'other');
        check('en', {}, 1.0001, 'one');
        check('en', {}, 1.0005, 'other');
        check('en', { maximumFractionDigits: 2 }, 0.996, 'one');
        check('en', { maximumFractionDigits: 1 }, 1.04, 'one');
        check('en', ceil, 0.2, 'one');
        check('en', ceil, 1.0000000000000001, 'one');
        check('en', ceil, -1.5, 'one');
        check('en', floor, -1.5, 'other');
        check('en', { maximumFractionDigits: 0, roundingMode: 'trunc' }, -1.5, 'one');
        check('en', { maximumFractionDigits: 0, roundingMode: 'expand' }, 1.2, 'other');
        check('en', { maximumFractionDigits: 0, roundingMode: 'halfEven' }, 2.5, 'other');
        check('en', { maximumFractionDigits: 0, roundingMode: 'halfEven' }, 1.5, 'other');
        check('en', { maximumFractionDigits: 0, roundingMode: 'halfTrunc' }, 1.5, 'one');
        check('en', { maximumFractionDigits: 0, roundingMode: 'halfFloor' }, -1.5, 'other');
        check('en', { maximumFractionDigits: 0, roundingMode: 'halfCeil' }, -1.5, 'one');
        check('en', { maximumFractionDigits: 0, roundingMode: 'halfExpand' }, -1.5, 'other');

        // Decimal strings round on their exact digits (exact, not Node's).
        check('en', ceil, '1.0000000000000001', 'other');
        check('en', floor, '0.99999999999999999', 'other');
        check('en', floor, '1.9999999999999999', 'one');
        check('pl', whole, '10000000000000000000002', 'few');
        check('en', {}, '1.0004', 'one');
        check('en', {}, '1.0000000000000001', 'one');

        // Other string forms behave as before.
        check('en', {}, ' 1.0 ', 'one');
        check('en', {}, '1e3', 'other');
        check('en', {}, '0x1', 'one');
        check('en', {}, '0b1', 'one');
        check('en', {}, '0o1', 'one');
        check('en', {}, '0x10', 'other');
        check('en', {}, '', 'other');
        check('en', {}, '  ', 'other');
        check('en', {}, 'Infinity', 'other');
        check('en', {}, '-Infinity', 'other');
        check('en', {}, 'NaN', 'other');
        check('en', {}, 'abc', 'other');
        check('en', ceil, { valueOf() { return '1.0000000000000001'; } }, 'other');
        check('en', {}, { toString() { return '1.0'; } }, 'one');
        check('en', {}, { valueOf() { return 1n; } }, 'one');

        // Significant digits.
        check('en', { maximumSignificantDigits: 1 }, 1.2, 'one');
        check('en', { maximumSignificantDigits: 1 }, 14, 'other');
        check('en', { maximumSignificantDigits: 2 }, 1.04, 'one');
        check('en', { maximumSignificantDigits: 2 }, 1.05, 'other');
        check('en', { minimumSignificantDigits: 2 }, 1, 'other');
        check('en', { minimumIntegerDigits: 3 }, 1, 'one');

        // A visible zero counts only where the rules of the language look at it.
        const tenth = { minimumFractionDigits: 1 };
        for (const l of ['en', 'de', 'nl', 'it', 'sv', 'pl', 'ru', 'sr']) check(l, tenth, 1, 'other');
        for (const l of ['es', 'pt', 'fr', 'ar', 'hi']) check(l, tenth, 1, 'one');
        check('gv', tenth, 1, 'many');
        check('sl', tenth, 1, 'few');
        check('en', { minimumFractionDigits: 1, maximumFractionDigits: 1 }, 1.04, 'other');

        // Unsupported languages and ordinals keep the selection they had before rounding.
        check('da', tenth, 1, 'one');
        check('en', { type: 'ordinal', minimumFractionDigits: 1 }, 1, 'one');

        // Compact notation keeps its exponent.
        check('fr', { notation: 'compact' }, 1000000, 'many');

        // A default locale is English. pt-PT keeps its unrounded selection.
        check(undefined, whole, 1.2, 'one');
        check('pt-PT', tenth, 1.0004, 'other');
        // Compact notation keeps its unrounded digits, so a decimal string reads as Node reads it here.
        check('en', { notation: 'compact' }, '1.0000000000000001', 'one');

        // roundingPriority and roundingIncrement are applied as NumberFormat applies them. trailingZeroDisplay
        // is applied here only: NumberFormat.format ignores it, so it does not match NumberFormat.
        // Node gives few, many, one, one, other, ERR:TypeError for these six.
        const morePrecision = { maximumSignificantDigits: 3, maximumFractionDigits: 1, roundingPriority: 'morePrecision' };
        check('sl', morePrecision, 100.5, 'few');
        check('gv', morePrecision, 1234567.5, 'many');
        check('en', { trailingZeroDisplay: 'stripIfInteger', minimumFractionDigits: 2 }, -1, 'one');
        check('en', { trailingZeroDisplay: 'stripIfInteger', minimumFractionDigits: 2 }, '-1.0', 'one');
        check('en', { roundingIncrement: 5, minimumFractionDigits: 1, maximumFractionDigits: 1 }, 1.2, 'other');
        check('en', { roundingIncrement: 5, maximumSignificantDigits: 2 }, 1.2, 'ERR:TypeError');
        // The default maximumFractionDigits is the default minimum when roundingIncrement is not 1
        // (SetNumberFormatDigitOptions), so 1 rounds to 0. Node throws a RangeError for these four.
        check('en', { roundingIncrement: 5 }, 1, 'other');
        check('en', { roundingIncrement: 5, minimumFractionDigits: 0 }, 1, 'other');
        check('en', { roundingIncrement: 5, minimumFractionDigits: 2 }, 1, 'other');
        check('en', { roundingIncrement: 5, notation: 'compact' }, 1, 'one');
        check('en', { roundingIncrement: 5, maximumFractionDigits: 0 }, 1, 'other');
        check('en', { roundingIncrement: 5, minimumFractionDigits: 3 }, 1, 'other');
        check('en', { roundingPriority: 'lessPrecision', maximumSignificantDigits: 2, maximumFractionDigits: 1 }, 1.04, 'one');
        check('en', { trailingZeroDisplay: 'stripIfInteger', minimumFractionDigits: 2, maximumFractionDigits: 2 }, 1.004, 'one');
        check('en', { trailingZeroDisplay: 'stripIfInteger', minimumFractionDigits: 2 }, 1.5, 'other');
        // Zero is one in Portuguese (Brazil), Hindi, Sinhala and Lingala, and other in pt-PT (CLDR).
        check('pt', {}, 0, 'one');
        check('hi', {}, 0, 'one');
        check('pt-PT', {}, 0, 'other');
        // Sinhala is one for 0 and 1, and for integer part 0 with a fraction of exactly 1 (CLDR i = 0 and f = 1).
        check('si', {}, 0.1, 'one');
        check('si', {}, 0.01, 'one');
        check('si', { minimumFractionDigits: 3, maximumFractionDigits: 3 }, 0.001, 'one');
        check('si', { minimumFractionDigits: 2 }, 0.01, 'one');
        check('si', { minimumFractionDigits: 2 }, 0.1, 'other');
        check('si', {}, 0.11, 'other');
        check('si', {}, 0.5, 'other');
        check('si', { maximumFractionDigits: 0 }, 0.1, 'one');
        check('pt', { roundingIncrement: 10, maximumFractionDigits: 0, roundingMode: 'floor' }, 1, 'one');

        // roundingPriority uses the magnitude after a carry: 9.96 rounds to 10 at two significant digits.
        const carry = { minimumSignificantDigits: 2, maximumSignificantDigits: 2, minimumFractionDigits: 1, maximumFractionDigits: 1 };
        check('sl', { ...carry, roundingPriority: 'morePrecision' }, 9.96, 'few');
        check('gv', { ...carry, roundingPriority: 'morePrecision' }, 9.96, 'many');
        check('pl', { ...carry, roundingPriority: 'morePrecision' }, 9.96, 'other');
        check('sl', { ...carry, roundingPriority: 'lessPrecision' }, 9.96, 'other');
        check('gv', { ...carry, roundingPriority: 'lessPrecision' }, 9.96, 'other');
        check('pl', { ...carry, roundingPriority: 'lessPrecision' }, 9.96, 'many');
        // roundingIncrement is range-checked, then floored: 1.5 reads as 1; 5000.5 is out of range.
        check('en', { roundingIncrement: 1.5, minimumFractionDigits: 0, maximumFractionDigits: 0 }, 1, 'one');
        check('en', { roundingIncrement: 1.5, minimumFractionDigits: 0, maximumFractionDigits: 0 }, 2, 'other');
        check('en', { roundingIncrement: 5000.5, minimumFractionDigits: 0, maximumFractionDigits: 0 }, 1, 'ERR:RangeError');

        // Scientific notation rounds the number, then selects on it, as Node does.
        check('en', { notation: 'scientific', maximumFractionDigits: 0 }, 1.2, 'one');
        check('en', { notation: 'scientific' }, 1000, 'other');

        // trailingZeroDisplay is read before the digit options are validated together, so its getter's
        // error wins. With an ordinary value the combination is refused.
        const invalid = [
            [{ roundingIncrement: 5, maximumSignificantDigits: 2 }, 'TypeError'],
            [{ roundingIncrement: 5, minimumFractionDigits: 0, maximumFractionDigits: 1 }, 'RangeError'],
            [{ minimumFractionDigits: 5, maximumFractionDigits: 2 }, 'RangeError'],
        ];
        for (const [options, error] of invalid) {
            const thrower = { ...options, get trailingZeroDisplay() { throw new Error('read'); } };
            check('en', thrower, 1, 'ERR:Error');
            check('en', { ...options, trailingZeroDisplay: 'auto' }, 1, 'ERR:' + error);
        }

        failures.join('\n') || 'passed'
    "#;

    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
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
