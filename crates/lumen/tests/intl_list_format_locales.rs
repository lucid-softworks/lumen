//! ListFormat joins items with the words and punctuation of its locale.
#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn list_patterns_follow_the_locale() {
    let source = r#"
        function same(actual, expected) {
            if (actual !== expected) throw Error('expected ' + expected + ', got ' + actual);
        }
        const cases = {
            en: ['a, b, and c', 'a, b, or c', 'a, b, c'],
            de: ['a, b und c', 'a, b oder c', 'a, b und c'],
            fr: ['a, b et c', 'a, b ou c', 'a, b et c'],
            es: ['a, b y c', 'a, b o c', 'a, b y c'],
            it: ['a, b e c', 'a, b o c', 'a, b e c'],
            pt: ['a, b e c', 'a, b ou c', 'a, b e c'],
            nl: ['a, b en c', 'a, b of c', 'a, b en c'],
            sv: ['a, b och c', 'a, b eller c', 'a, b, c'],
            pl: ['a, b i c', 'a, b lub c', 'a, b i c'],
            sl: ['a, b in c', 'a, b ali c', 'a, b in c'],
            ru: ['a, b и c', 'a, b или c', 'a b c'],
            sr: ['a, b и c', 'a, b или c', 'a, b и c'],
            tr: ['a, b ve c', 'a, b veya c', 'a b c'],
            ar: ['a وb وc', 'a أو b أو c', 'a، وb، وc'],
            hi: ['a, b, और c', 'a, b या c', 'a, b, और c'],
            si: ['a, b, සහ c', 'a, b, හෝ c', 'a, b, සහ c'],
            th: ['a b และc', 'a, b หรือ c', 'a b และ c'],
            ko: ['a, b 및 c', 'a, b 또는 c', 'a b c'],
            ja: ['a、b、c', 'a、b、またはc', 'a b c'],
            zh: ['a、b和c', 'a、b或c', 'abc'],
            'zh-TW': ['a、b和c', 'a、b或c', 'a b c'],
        };
        const types = ['conjunction', 'disjunction', 'unit'];
        for (const locale in cases)
            types.forEach((type, k) => same(
                new Intl.ListFormat(locale, {type}).format(['a', 'b', 'c']), cases[locale][k]));

        const pair = (locale, options) => new Intl.ListFormat(locale, options).format(['a', 'b']);
        same(pair('de'), 'a und b');
        same(pair('ja', {type: 'disjunction'}), 'aまたはb');
        same(pair('nl', {style: 'short'}), 'a & b');
        same(pair('en', {style: 'narrow'}), 'a, b');
        same(pair('pt', {type: 'unit', style: 'narrow'}), 'a b');
        same(pair('pt-PT', {type: 'unit', style: 'narrow'}), 'a e b');
        const narrow = (locale) =>
            new Intl.ListFormat(locale, {style: 'narrow'}).format(['a', 'b', 'c']);
        same(narrow('zh'), 'a、b、c');
        same(narrow('zh-Hant'), 'a、b和c');
        same(narrow('zh-Hans-HK'), 'a、b、c');

        same(new Intl.ListFormat('de').formatToParts(['a', 'b', 'c'])
            .map(p => p.type + ':' + p.value).join('|'),
            'element:a|literal:, |element:b|literal: und |element:c');
        same(new Intl.ListFormat('tr').resolvedOptions().locale, 'tr');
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
