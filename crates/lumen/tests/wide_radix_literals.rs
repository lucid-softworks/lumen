use lumen::{bytecode::Tier, Completion, Engine};

// Hex, octal, binary and legacy octal literals wider than 64 bits round to the nearest Number.
#[test]
fn wide_radix_literals_round_to_the_nearest_number() {
    let source = r#"
        function same(actual, expected, label) {
            if (!Object.is(actual, expected)) throw new Error(label + ': got ' + actual + ', expected ' + expected);
        }
        const evaluate = (0, eval);

        same(0xffffffffffffffff, 2 ** 64, 'widest u64');
        same(0x10000000000000000, 2 ** 64, 'hex');
        same(0X1_0000_0000_0000_0000, 2 ** 64, 'separators');
        same(0o7777777777777777777777777, 2 ** 75, 'octal');
        same(evaluate('0b1' + '0'.repeat(70)), 2 ** 70, 'binary');
        same(07777777777777777777777777, 2 ** 75, 'legacy octal');
        same(0777777777777777777777, 2 ** 63, 'legacy octal within 64 bits');
        same(evaluate('0x' + '0'.repeat(40) + 'ff'), 255, 'leading zeros');
        same(evaluate('0x' + 'f'.repeat(256)), Infinity, 'overflow');
        same(evaluate('0' + '7'.repeat(400)), Infinity, 'legacy overflow');
        for (const [prefix, digit] of [['0x', 'f'], ['0o', '7'], ['0b', '1'], ['0', '7']]) {
            same(evaluate(prefix + digit.repeat(200000)), Infinity, 'long overflow ' + prefix);
        }
        same(evaluate('0x' + '0'.repeat(200000) + 'ff'), 255, 'long leading zeros');
        same(Object.keys({ 0x10000000000000000: 1 })[0], '18446744073709552000', 'property name');

        // Each value sits on, just below or just above a tie, next to an even or odd significand.
        for (const width of [64n, 65n, 70n, 200n, 1023n]) {
            const unit = 1n << (width - 52n);
            for (const low of [0n, 1n]) {
                for (const delta of [-1n, 0n, 1n]) {
                    const value = (1n << width) + low * unit + unit / 2n + delta;
                    for (const [prefix, radix] of [['0x', 16], ['0o', 8], ['0b', 2], ['0', 8]]) {
                        same(evaluate(prefix + value.toString(radix)), Number(value), prefix + width + ' ' + low + ' ' + delta);
                    }
                }
            }
        }

        for (const invalid of ['0x', '0o', '0b', '0xg', '0o8', '0b2', '0x1__0', '0x10000000000000000_']) {
            let name = 'none';
            try { evaluate(invalid); } catch (error) { name = error.name; }
            same(name, 'SyntaxError', invalid);
        }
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
