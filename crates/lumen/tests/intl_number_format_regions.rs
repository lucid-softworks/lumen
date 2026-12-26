#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

/// A region's own separators win over its language's: es-MX and it-CH are not Spain and Italy.
/// Expected output is Node's.
#[test]
fn number_format_separators_follow_the_region() {
    let source = r#"
        const cases = [
            ['en', '1,234,567.5'],
            ['en-ZA', '1\u00a0234\u00a0567,5'],
            ['de', '1.234.567,5'],
            ['de-CH', "1'234'567.5"],
            ['de-LI', "1'234'567.5"],
            ['fr', '1\u202f234\u202f567,5'],
            ['fr-CA', '1\u00a0234\u00a0567,5'],
            ['fr-LU', '1.234.567,5'],
            ['es-ES', '1.234.567,5'],
            ['es-MX', '1,234,567.5'],
            ['es-419', '1,234,567.5'],
            ['es-CR', '1\u00a0234\u00a0567,5'],
            ['it', '1.234.567,5'],
            ['it-CH', "1'234'567.5"],
            ['pt-PT', '1\u00a0234\u00a0567,5'],
            ['pt-AO', '1\u00a0234\u00a0567,5'],
            ['pt-BR', '1.234.567,5'],
            ['ar-DZ', '1.234.567,5'],
            ['en-AT', '1.234.567,5'],
            ['fr-CH', "1'234'567,5"],
            ['pt-CV', '1\u00a0234\u00a0567,5'],
            ['en-ID', '1.234.567,5'],
            ['sw-CD', '1.234.567,5'],
            ['es-Latn-MX', '1.234.567,5'],
            ['en-Latn-ZA', '1,234,567.5'],
            ['pt-Latn-PT', '1.234.567,5'],
        ];
        const failures = [];
        for (const [locale, expected] of cases) {
            const formatter = new Intl.NumberFormat(locale);
            const got = formatter.format(1234567.5);
            const parts = formatter.formatToParts(1234567.5);
            if (parts.map(p => p.value).join('') !== expected ||
                parts.map(p => p.type).join() !== 'integer,group,integer,group,integer,decimal,fraction')
                failures.push(locale + ' unexpected parts ' + JSON.stringify(parts));
            if (got !== expected) failures.push(locale + ' ' + got + ' should be ' + expected);
        }
        // A script subtag also selects the language's grouping and currency placement.
        const locale = 'es-Latn-MX';
        if (new Intl.NumberFormat(locale).format(1234.5) !== '1234,5')
            failures.push('unexpected script grouping');
        const compact = new Intl.NumberFormat(locale, {
            style: 'currency', currency: 'EUR', notation: 'compact'
        });
        const parts = compact.formatToParts(1500000);
        if (parts.at(-1).type !== 'currency' ||
            parts.map(p => p.value).join('') !== compact.format(1500000))
            failures.push('unexpected script currency parts');
        failures.join('\n') || 'passed'
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        match engine.eval(source, false).unwrap() {
            Completion::Value(value) => assert_eq!(value, "passed", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}
