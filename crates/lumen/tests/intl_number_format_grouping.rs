//! Currency placement and the minimum number of grouped digits follow the locale.
#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn currency_placement_and_minimum_grouping() {
    let source = r#"
        function same(actual, expected) {
            if (actual !== expected) throw Error('expected ' + expected + ', got ' + actual);
        }
        const format = (locale, value, options) =>
            new Intl.NumberFormat(locale, options).format(value).replaceAll('\u00a0', ' ');
        const eur = {style: 'currency', currency: 'EUR'};
        for (const locale of ['es', 'es-ES', 'it']) {
            same(format(locale, 5, eur), '5,00 €');
            same(format(locale, -1234.5, eur), '-1234,50 €');
            same(format(locale, 12345, eur), '12.345,00 €');
            same(format(locale, -5, {...eur, currencySign: 'accounting'}), '-5,00 €');
            same(format(locale, 1234), '1234');
            same(format(locale, 1234n), '1234');
            same(format(locale, 12345), '12.345');
            same(format(locale, 1234567), '1.234.567');
            same(format(locale, 1234, {useGrouping: 'always'}), '1.234');
            same(format(locale, 1234, {useGrouping: 'min2'}), '1234');
            same(format(locale, 12345, {useGrouping: false}), '12345');
        }
        same(format('pl', 1234), '1234');
        same(format('pl', 12345), '12 345');
        same(format('pt-PT', 1234), '1234');
        same(format('pt-BR', 1234), '1.234');
        same(format('de', 1234), '1.234');
        same(format('en', 1234), '1,234');
        same(format('en', 1234, {useGrouping: 'min2'}), '1234');

        // Latin American Spanish keeps the symbol first and groups four digits.
        same(format('es-MX', 5, eur).startsWith('€'), true);
        for (const locale of ['es-MX', 'es-419', 'es-ES']) {
            const code = format(locale, 1234, {...eur, currencyDisplay: 'code'});
            same(code.startsWith('EUR'), locale !== 'es-ES');
            same(code.endsWith('EUR'), locale === 'es-ES');
            same(format(locale, 1234) === '1234', locale === 'es-ES');
        }

        // A currency code after the amount has no trailing space.
        for (const locale of ['es', 'it', 'de'])
            same(format(locale, 5, {...eur, currencyDisplay: 'code'}), '5,00 EUR');
        same(format('en', 5, {...eur, currencyDisplay: 'code'}), 'EUR 5.00');
        same(new Intl.NumberFormat('es', eur).formatToParts(-1234.5)
            .map(p => p.type).join(),
            'minusSign,integer,decimal,fraction,literal,currency');

        // Compact amounts place the currency by region in both the text and the parts.
        for (const locale of ['es-ES', 'it', 'es-MX', 'es-419']) {
            const compact = new Intl.NumberFormat(locale, {...eur, notation: 'compact'});
            const parts = compact.formatToParts(1500000);
            const after = locale === 'es-ES' || locale === 'it';
            same(parts.at(after ? -1 : 0).type, 'currency');
            same(parts.map(p => p.value).join(''), compact.format(1500000));
            const values = type => parts.filter(p => p.type === type).map(p => p.value).join('|');
            same(values('currency'), '€');
            same(values('compact'), locale === 'it' ? 'Mln' : 'M');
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
