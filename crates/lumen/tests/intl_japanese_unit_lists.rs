//! Japanese unit-list separators follow CLDR; formatting concatenates JS code units.
#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn japanese_unit_list_widths_and_surrogate_boundaries() {
    let source = r#"
        function same(actual, expected) {
            if (actual !== expected) throw Error('expected ' + expected + ', got ' + actual);
        }
        const make = (locale, style) => new Intl.ListFormat(locale, {type: 'unit', style});
        const narrow = make('ja-JP', 'narrow');
        same(narrow.format(['A', 'B']), 'AB');
        same(narrow.format(['A', 'B', 'C', 'D']), 'ABCD');
        same(narrow.format(['\uD83D', '', '\uDE00']), '😀');
        same(narrow.format(['\uD83D', 'A']), '\uD83DA');
        const parts = narrow.formatToParts(['\uD83D', '\uDE00']);
        same(parts.length, 2);
        same(parts[0].type, 'element');
        same(parts[1].type, 'element');
        same(parts[0].value, '\uD83D');
        same(parts[1].value, '\uDE00');
        for (const style of ['short', 'long']) {
            same(make('ja', style).format(['A', 'B', 'C', 'D']), 'A B C D');
        }
        same(make('en', 'narrow').format(['A', 'B']), 'A B');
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
