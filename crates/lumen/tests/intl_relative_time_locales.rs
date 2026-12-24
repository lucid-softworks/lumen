//! RelativeTimeFormat uses the CLDR patterns and plural categories of its locale.
#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn relative_time_follows_the_locale() {
    let source = r#"
        function same(actual, expected) {
            if (actual !== expected) throw Error('expected ' + expected + ', got ' + actual);
        }
        const format = (locale, value, unit, options) =>
            new Intl.RelativeTimeFormat(locale, options).format(value, unit);
        const auto = (locale, value, unit) => format(locale, value, unit, {numeric: 'auto'});

        const german = new Intl.RelativeTimeFormat('de');
        for (const [n, expected] of [[0.9999, 'in 1 Tag'], [1.9999, 'in 2 Tagen'], [1.0005, 'in 1,001 Tagen']]) {
            same(german.format(n, 'day'), expected);
            same(german.formatToParts(n, 'day').map(p => p.value).join(''), expected);
        }
        same(auto('ja', -1, 'day'), '昨日');
        same(auto('es', -2, 'day'), 'anteayer');
        same(auto('de', 2, 'day'), 'übermorgen');
        same(auto('fr', 0, 'year'), 'cette année');
        same(auto('en', -1, 'day'), 'yesterday');
        same(auto('en', -2, 'day'), '2 days ago');
        same(auto('en', 1.5, 'day'), 'in 1.5 days');
        same(auto('en', -0.5, 'day'), '0.5 days ago');

        const minusTwo = {
            en: '2 months ago', de: 'vor 2 Monaten', fr: 'il y a 2 mois', es: 'hace 2 meses',
            it: '2 mesi fa', pt: 'há 2 meses', nl: '2 maanden geleden', ja: '2 か月前',
            zh: '2个月前', 'zh-TW': '2 個月前', ko: '2개월 전', ru: '2 месяца назад',
            ar: 'قبل شهرين', pl: '2 miesiące temu', sv: 'för 2 månader sedan', hi: '2 माह पहले',
        };
        for (const locale in minusTwo) same(format(locale, -2, 'months'), minusTwo[locale]);

        same(format('ar-u-nu-arab', 3, 'hours'), 'خلال ٣ ساعات');
        same(format('ar-u-nu-latn', 11, 'hours'), 'خلال 11 ساعة');
        same(format('ar-u-nu-latn', 100, 'hours'), 'خلال 100 ساعة');
        same([1, 3, 5, 11, 21, 1.5].map(n => format('ru', n, 'day')).join('|'),
            'через 1 день|через 3 дня|через 5 дней|через 11 дней|через 21 день|через 1,5 дня');
        same(format('pl', 5, 'day'), 'za 5 dni');
        same(format('hi', 0.5, 'hour'), '0.5 घंटे में');

        same(format('en', -3, 'month', {style: 'short'}), '3 mo. ago');
        same(format('en', -3, 'month', {style: 'narrow'}), '3mo ago');
        same(format('en', -1, 'year', {style: 'short', numeric: 'auto'}), 'last yr.');

        const parts = (locale, value) =>
            new Intl.RelativeTimeFormat(locale).formatToParts(value, 'month')
                .map(p => p.type + ':' + p.value + ':' + p.unit).join('|');
        same(parts('de', -2), 'literal:vor :undefined|integer:2:month|literal: Monaten:undefined');
        same(parts('ar', -2), 'literal:قبل شهرين:undefined');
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
