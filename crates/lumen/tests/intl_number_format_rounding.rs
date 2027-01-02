#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

/// NumberFormat.format rounds a value after a carry with the magnitude of the rounded result, and it
/// reads roundingIncrement as GetNumberOption does (range check, then floor). The expected strings
/// are Node.js 26.15.1's.
#[test]
fn number_format_round_priority_after_carry_and_rounding_increment() {
    let source = r#"
        const failures = [];
        const check = (value, options, expected) => {
            let got;
            try {
                got = new Intl.NumberFormat('en', options).format(value);
            } catch (e) {
                got = 'ERR:' + e.name;
            }
            if (got !== expected)
                failures.push(`${JSON.stringify(options)} ${String(value)}: got ${got}, expected ${expected}`);
        };
        const sig2 = { minimumSignificantDigits: 2, maximumSignificantDigits: 2, minimumFractionDigits: 1, maximumFractionDigits: 1 };
        const sig2b = { minimumSignificantDigits: 2, maximumSignificantDigits: 2, minimumFractionDigits: 2, maximumFractionDigits: 2 };

        check(9.96, { ...sig2, roundingPriority: 'morePrecision' }, '10.0');
        check(9.96, { ...sig2, roundingPriority: 'lessPrecision' }, '10');
        check(0.996, { ...sig2b, roundingPriority: 'morePrecision' }, '1.00');
        check(0.996, { ...sig2b, roundingPriority: 'lessPrecision' }, '1.0');

        // roundingIncrement 1.5 reads as 1; 2.7 reads as 2; 5000.5 and 0.5 are out of range.
        check(1.5, { roundingIncrement: 1.5, minimumFractionDigits: 0, maximumFractionDigits: 0 }, '2');
        check(1, { roundingIncrement: 2.7, minimumFractionDigits: 1, maximumFractionDigits: 1 }, '1.0');
        check(2.5, { roundingIncrement: 2.7, minimumFractionDigits: 1, maximumFractionDigits: 1 }, '2.6');
        check(1, { roundingIncrement: 5000.5, minimumFractionDigits: 0, maximumFractionDigits: 0 }, 'ERR:RangeError');
        check(1, { roundingIncrement: 0.5, minimumFractionDigits: 0, maximumFractionDigits: 0 }, 'ERR:RangeError');

        // trailingZeroDisplay is read before the digit options are validated together, so its getter's
        // error wins. With an ordinary value the combination is refused.
        const invalid = [
            [{ roundingIncrement: 5, maximumSignificantDigits: 2 }, 'TypeError'],
            [{ roundingIncrement: 5, minimumFractionDigits: 0, maximumFractionDigits: 1 }, 'RangeError'],
            [{ minimumFractionDigits: 5, maximumFractionDigits: 2 }, 'RangeError'],
        ];
        for (const [options, error] of invalid) {
            const thrower = { ...options, get trailingZeroDisplay() { throw new Error('read'); } };
            check(1, thrower, 'ERR:Error');
            check(1, { ...options, trailingZeroDisplay: 'auto' }, 'ERR:' + error);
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
