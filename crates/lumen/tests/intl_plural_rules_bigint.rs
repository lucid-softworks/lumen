#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn plural_rules_accept_bigints() {
    let source = r#"
        function same(actual, expected) {
            if (!Object.is(actual, expected)) throw new Error(`got ${String(actual)}, expected ${String(expected)}`);
        }
        const numbers = [0, 1, 2, 3, 4, 5, 10, 12, 21, 22, 100, 101, 1e3, 1e4, 1e5, 1e6, 3e6, 1e12];
        for (const locale of ['en', 'fr', 'pl', 'sl', 'gv', 'zh']) {
            for (const notation of ['standard', 'compact']) {
                const rules = new Intl.PluralRules(locale, { notation });
                for (const n of numbers) {
                    same(rules.select(BigInt(n)), rules.select(n));
                    same(rules.select(BigInt(-n)), rules.select(-n));
                    for (const end of numbers) {
                        const expected = rules.selectRange(n, end);
                        same(rules.selectRange(BigInt(n), BigInt(end)), expected);
                        same(rules.selectRange(n, BigInt(end)), expected);
                        same(rules.selectRange(BigInt(n), end), expected);
                    }
                }
            }
        }

        // The last digits decide the category far beyond the range of a Number.
        const pl = new Intl.PluralRules('pl');
        same(pl.select(10n ** 400n + 2n), 'few');
        same(pl.select(-(10n ** 400n) - 3n), 'few');
        same(pl.select(10n ** 400n + 12n), 'many');
        same(pl.select(2n ** 64n + 6n), 'few');
        same(pl.selectRange(1, 10n ** 400n + 2n), 'few');
        const fr = new Intl.PluralRules('fr');
        same(fr.select(10n ** 30n), 'many');
        same(fr.select(10n ** 30n + 1n), 'other');
        same(new Intl.PluralRules('en').select(10n ** 20n + 1n), 'other');

        // Objects convert to a primitive first, once.
        let calls = 0;
        const box = { valueOf() { calls++; return 1n; } };
        same(new Intl.PluralRules('en').select(box), 'one');
        same(calls, 1);
        same(new Intl.PluralRules('en').select(Object(1n)), 'one');

        // Other inputs behave as before.
        same(new Intl.PluralRules('en').select('1'), 'one');
        same(new Intl.PluralRules('en').select(Infinity), 'other');
        same(new Intl.PluralRules('en').select(NaN), 'other');
        for (const args of [[NaN, 1n], [1n, NaN]]) {
            let error;
            try { pl.selectRange(...args); } catch (e) { error = e; }
            same(error instanceof RangeError, true);
        }
        let error;
        try { pl.select(Symbol()); } catch (e) { error = e; }
        same(error instanceof TypeError, true);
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
