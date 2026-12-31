//! Arabic unit list patterns are shared by ListFormat and DurationFormat.
#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn arabic_unit_list_separators() {
    let source = r#"
        function same(actual, expected) {
            if (actual !== expected) throw Error('expected ' + expected + ', got ' + actual);
        }
        for (const style of ['long', 'short', 'narrow']) {
            const list = new Intl.ListFormat('ar-EG', {type: 'unit', style});
            const middle = style === 'narrow' ? ' و' : '، و';
            same(list.format(['A', 'B']), 'A وB');
            const parts = list.formatToParts(['A', 'B', 'C', 'D']);
            same(parts.map(p => p.type).join(','), 'element,literal,element,literal,element,literal,element');
            same(parts.map(p => p.value).join(''), ['A', 'B', 'C', 'D'].join(middle));

            const df = new Intl.DurationFormat('ar', {style});
            const a = df.format({years: 1}), b = df.format({months: 2}), c = df.format({days: 3});
            same(df.format({years: 1, months: 2}), a + ' و' + b);
            const duration = df.formatToParts({years: 1, months: 2, days: 3});
            same(duration.map(p => p.value).join(''), [a, b, c].join(middle));
            same(duration.filter(p => p.unit === undefined && p.type === 'literal')
                         .map(p => p.value).join('|'), [middle, middle].join('|'));
        }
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
