use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn long_radix_strings_round_once() {
    let source = r#"
        function same(actual, expected) {
            if (!Object.is(actual, expected)) throw new Error(`got ${String(actual)}, expected ${String(expected)}`);
        }
        // One bit past a tie, far beyond the significand.
        same(Number('0x1000000000000081'), 2 ** 60 + 256);
        same(Number('0x10000000000000800001'), 2 ** 76 + 2 ** 24);
        same(Number('0b1' + '0'.repeat(52) + '11'), 2 ** 54 + 4);
        same(parseInt('1000000000000081', 16), 2 ** 60 + 256);
        same(parseInt('-0x1000000000000081'), -(2 ** 60 + 256));
        same(parseInt('1' + '0'.repeat(52) + '11 rest', 2), 2 ** 54 + 4);

        // The result matches the exact BigInt conversion around every tie.
        for (const [prefix, radix] of [['0x', 16], ['0o', 8], ['0b', 2]]) {
            for (const width of [53n, 54n, 55n, 63n, 64n, 65n, 66n, 200n, 1023n]) {
                for (const low of [0n, 1n, 2n, 3n]) {
                    for (const delta of [-1n, 0n, 1n]) {
                        const drop = width > 53n ? width - 53n : 0n;
                        const half = drop > 0n ? 1n << (drop - 1n) : 0n;
                        const value = (1n << width) + (low << drop) + half + delta;
                        const digits = value.toString(radix);
                        same(Number(prefix + digits), Number(value));
                        same(parseInt(digits, radix), Number(value));
                    }
                }
            }
        }

        // Leading zeros, overflow and short inputs.
        same(Number('0x' + '0'.repeat(400) + 'ff'), 255);
        same(Number('0x' + 'f'.repeat(256)), Infinity);
        same(Number('0x' + 'f'.repeat(13) + '8' + '0'.repeat(242)), Number.MAX_VALUE);
        same(Number('0x1' + '0'.repeat(256)), Infinity);
        same(parseInt('-' + '0'.repeat(20), 2), -0);
        same(Number('0x'), NaN);
        same(Number('0x1000000000000081g'), NaN);
        same(parseInt('zzzzzzzzzzzzzz', 16), NaN);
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
