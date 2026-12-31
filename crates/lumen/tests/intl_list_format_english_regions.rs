//! English list patterns follow the CLDR parent of the region: en-001 or en.
#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn english_list_patterns_follow_the_region() {
    let source = r#"
        function check(locales, type, style, pair, triple) {
            for (const locale of locales) {
                const f = new Intl.ListFormat(locale, {type, style});
                const actual = [f.format(['a', 'b']), f.format(['a', 'b', 'c'])].join(' | ');
                const expected = pair + ' | ' + triple;
                if (actual !== expected)
                    throw Error([locale, type, style, 'expected', expected, 'got', actual].join(' '));
            }
        }
        // The last four have no en-001 parent in CLDR, so they inherit from en.
        const american = ['en', 'en-US', 'en-Latn-US', 'en-PH', 'en-PR', 'en-AE', 'en-KR'];
        // en-DE inherits through en-150, and en-CA has the same patterns in its own data.
        const world = ['en-001', 'en-150', 'en-SG', 'en-GB', 'en-Latn-GB', 'en-GB-oxendict',
            'en-GB-u-ca-buddhist', 'en-AU', 'en-NZ', 'en-ZA', 'en-HK', 'en-DE', 'en-CA'];
        const all = [...american, ...world, 'en-IN'];

        check(american, 'conjunction', 'long', 'a and b', 'a, b, and c');
        check(american, 'conjunction', 'short', 'a & b', 'a, b, & c');
        check([...world, 'en-IN'], 'conjunction', 'long', 'a and b', 'a, b and c');
        check([...world, 'en-IN'], 'conjunction', 'short', 'a and b', 'a, b and c');
        check([...american, ...world], 'conjunction', 'narrow', 'a, b', 'a, b, c');
        check(['en-IN'], 'conjunction', 'narrow', 'a, b', 'a, b, and c');
        for (const style of ['long', 'short', 'narrow']) {
            check(american, 'disjunction', style, 'a or b', 'a, b, or c');
            check([...world, 'en-IN'], 'disjunction', style, 'a or b', 'a, b or c');
        }
        check(all, 'unit', 'long', 'a, b', 'a, b, c');
        check(all, 'unit', 'short', 'a, b', 'a, b, c');
        check(all, 'unit', 'narrow', 'a b', 'a b c');
        'ok'
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(source, false).unwrap() {
            Completion::Value(value) => assert_eq!(value, "ok", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}
