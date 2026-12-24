#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn number_format_keeps_bigint_digits() {
    let source = r#"
        function same(actual, expected) {
            if (!Object.is(actual, expected)) throw new Error(`got ${String(actual)}, expected ${String(expected)}`);
        }
        const format = (value, options, locale = 'en') => new Intl.NumberFormat(locale, options).format(value);
        const group = digits => digits.replace(/\B(?=(\d{3})+$)/g, ',');
        const zeros = n => '0'.repeat(n);
        const big = 10n ** 400n + 5n;
        const digits = '1' + zeros(399) + '5';

        same(format(big), group(digits));
        same(format(-big), '-' + group(digits));
        same(format(big, { useGrouping: false }), digits);
        same(format(big, { style: 'percent' }), group(digits + '00') + '%');
        same(format(big, { style: 'currency', currency: 'USD' }), '$' + group(digits) + '.00');
        same(format(big, { style: 'unit', unit: 'meter', unitDisplay: 'long' }), group(digits) + ' meters');
        same(format(big, { notation: 'scientific' }), '1E400');
        same(format(-big, { notation: 'scientific' }), '-1E400');
        same(format(big, { notation: 'engineering' }), '10E399');
        same(format(big, { notation: 'compact' }), group('1' + zeros(388)) + 'T');
        same(format(big, { minimumFractionDigits: 2 }), group(digits) + '.00');

        // Rounding looks at every digit.
        const max3 = { maximumSignificantDigits: 3 };
        same(format(big, max3), group('1' + zeros(400)));
        same(format(big, { ...max3, roundingMode: 'ceil' }), group('101' + zeros(398)));
        same(format(-big, { ...max3, roundingMode: 'ceil' }), '-' + group('1' + zeros(400)));
        same(format(-big, { ...max3, roundingMode: 'floor' }), '-' + group('101' + zeros(398)));
        const tie = 1005n * 10n ** 397n;
        same(format(tie, { ...max3, roundingMode: 'halfEven' }), group('1' + zeros(400)));
        same(format(tie + 1n, { ...max3, roundingMode: 'halfEven' }), group('101' + zeros(398)));
        same(format(tie, { ...max3, roundingMode: 'halfTrunc' }), group('1' + zeros(400)));
        same(format(tie + 1n, { ...max3, roundingMode: 'halfTrunc' }), group('101' + zeros(398)));
        const fives = { roundingIncrement: 5, maximumFractionDigits: 0, minimumFractionDigits: 0 };
        same(format(big + 2n, fives), group(digits));
        same(format(big + 3n, fives), group('1' + zeros(398) + '10'));
        same(format(10n ** 30n + 1n, { ...max3, roundingMode: 'expand' }), group('101' + zeros(28)));

        // The other entry points share the digits.
        const nf = new Intl.NumberFormat('en');
        same(nf.formatToParts(big).map(part => part.value).join(''), group(digits));
        same(nf.formatToParts(big).some(part => part.type === 'infinity'), false);
        same(nf.formatRange(1n, big), '1\u2013' + group(digits));
        same(nf.formatRange(big, big + 1n), group(digits) + '\u2013' + group('1' + zeros(399) + '6'));

        // Objects convert to a primitive once, with the number hint.
        let calls = 0;
        const counted = value => ({ valueOf() { calls++; return value; }, toString() { throw new Error('toString'); } });
        const hinted = { [Symbol.toPrimitive](hint) { calls++; return hint === 'number' ? big : 0; } };
        for (const value of [Object(big), counted(big), hinted]) {
            same(nf.format(value), group(digits));
            same(nf.formatToParts(value).map(part => part.value).join(''), group(digits));
        }
        same(calls, 4);
        same(nf.format(counted('12345678901234567890.5')), '12,345,678,901,234,567,890.5');
        same(calls, 5);
        const order = [];
        const end = (name, value) => ({ valueOf() { order.push(name); return value; } });
        const range = '1\u2013' + group(digits);
        same(nf.formatRange(end('a', 1n), end('b', big)), range);
        same(nf.formatRangeToParts(end('c', 1n), end('d', big)).map(part => part.value).join(''), range);
        same(order.join(), 'a,b,c,d');

        // Strings past the Number range still round to infinity.
        for (const infinite of [digits, '1e400', Infinity]) {
            same(nf.format(infinite), '\u221e');
            same(nf.format('-' + infinite), '-\u221e');
        }
        same(nf.format(NaN), 'NaN');
        same(format(5e-324, { notation: 'scientific' }), '5E-324');
        same(format(1.5e300, { notation: 'scientific' }), '1.5E300');
        // Two shortest decimals are equally close; Number::toString picks the even one.
        same(format(126534468261525.12), '126,534,468,261,525.12');
        same(format(126534468261525.12, { style: 'percent', maximumFractionDigits: 5 }), '12,653,446,826,152,512%');
        // A mantissa that rounds up to ten moves to the next exponent.
        for (const notation of ['scientific', 'engineering']) {
            same(format(10n ** 42n - 1n, { notation, maximumFractionDigits: 1 }), '1E42');
            same(format(-9999999, { notation, maximumFractionDigits: 1 }), notation === 'scientific' ? '-1E7' : '-10E6');
            same(format(1e-7, { notation, maximumFractionDigits: 1, style: 'percent' }), notation === 'scientific' ? '1E-5%' : '10E-6%');
        }
        same(format(999999, { notation: 'engineering', maximumFractionDigits: 0 }), '1E6');
        // Compact notation follows the digit options, and percent scales the decimal digits.
        same(format(11027207541893709375006816064n, { notation: 'compact', maximumFractionDigits: 0, roundingIncrement: 5 }), '11,027,207,541,893,710T');
        same(format(99659599.55, { notation: 'compact', maximumFractionDigits: 1 }), '99.7M');
        same(format(0.29, { style: 'percent', roundingMode: 'floor' }), '29%');
        const meters = { style: 'unit', unit: 'meter', unitDisplay: 'long' };
        same(format(1000, { ...meters, notation: 'scientific' }), '1E3 meters');
        same(format(-1234.5, { notation: 'engineering' }), '-1.235E3');
        same(nf.format('12345678901234567890.5'), '12,345,678,901,234,567,890.5');
        same(format(1.015, { maximumFractionDigits: 2 }), '1.02');
        'passed'
    "#;

    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        // Run cold on the interpreter first, then compiled from the first call.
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
