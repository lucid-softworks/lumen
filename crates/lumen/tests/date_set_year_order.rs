use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn set_year_captures_date_before_coercing_the_argument() {
    let source = r#"
        function same(actual, expected, label) {
            if (!Object.is(actual, expected)) {
                throw new Error(label + ': got ' + actual + ', expected ' + expected);
            }
        }
        const original = () => new Date(2000, 1, 1, 1, 2, 3, 4);
        const expected = new Date(1901, 1, 1, 1, 2, 3, 4).getTime();
        for (const mutate of [
            d => d.setHours(12),
            d => d.setTime(NaN),
            d => d.setTime(0)
        ]) {
            const d = original();
            same(d.setYear({ valueOf() { mutate(d); return 1; } }), expected, 'return value');
            same(d.getTime(), expected, 'original time');
        }
        const invalid = new Date(NaN);
        same(invalid.setYear({ valueOf() { invalid.setTime(expected); return 1; } }),
             new Date(1901, 0, 1).getTime(), 'original invalid date');
        let called = false;
        try {
            Date.prototype.setYear.call({}, { valueOf() { called = true; return 0; } });
            throw Error('missing TypeError');
        } catch (e) { same(e instanceof TypeError, true, 'receiver'); }
        same(called, false, 'invalid receiver before coercion');
        const sentinel = {};
        const d = original();
        try {
            d.setYear({ valueOf() { d.setHours(12); throw sentinel; } });
            throw Error('missing exception');
        } catch (e) { same(e, sentinel, 'coercion exception'); }
        same(d.getHours(), 12, 'side effect survives exception');
        for (const [year, full] of [[-0.5, 1900], [99.9, 1999], [100, 100], [-1, -1]]) {
            const date = original();
            same(date.setYear(year), date.getTime(), 'stored return');
            same(date.getFullYear(), full, 'legacy year normalization');
        }
        for (const year of [NaN, Infinity, -Infinity]) {
            const date = original();
            same(date.setYear(year), NaN, 'invalid year return');
            same(date.getTime(), NaN, 'invalid year storage');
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
