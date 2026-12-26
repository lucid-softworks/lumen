#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

/// Expected parts are Node's.
#[test]
fn format_to_parts_tells_an_exponent_from_a_letter_e() {
    let source = r#"
        const failures = [];
        const check = (locale, options, value, expected) => {
            const f = new Intl.NumberFormat(locale, options);
            const parts = f.formatToParts(value);
            const got = parts.map(p => p.type + ':' + p.value).join('|').replaceAll('\u00a0', '_');
            if (got !== expected) failures.push(got + ' should be ' + expected);
            if (parts.map(p => p.value).join('') !== f.format(value)) failures.push('text ' + got);
        };
        const code = c => ({ style: 'currency', currency: c, currencyDisplay: 'code' });
        const scientific = { notation: 'scientific' };

        check('en', code('EUR'), 5, 'currency:EUR|literal:_|integer:5|decimal:.|fraction:00');
        check('en', code('SEK'), -12345,
            'minusSign:-|currency:SEK|literal:_|integer:12|group:,|integer:345|decimal:.|fraction:00');
        check('en', { ...code('SEK'), currencySign: 'accounting' }, -5,
            'literal:(|currency:SEK|literal:_|integer:5|decimal:.|fraction:00|literal:)');
        check('en', { ...code('EUR'), ...scientific }, 0.00012,
            'currency:EUR|literal:_|integer:1|decimal:.|fraction:2|' +
            'exponentSeparator:E|exponentMinusSign:-|exponentInteger:4');

        // An affix after the exponent is not part of it.
        check('de', { style: 'currency', currency: 'EUR', ...scientific }, 12345,
            'integer:1|decimal:,|fraction:235|exponentSeparator:E|exponentInteger:4|literal:_|currency:€');
        check('en', { style: 'percent', ...scientific }, 5,
            'integer:5|exponentSeparator:E|exponentInteger:2|percentSign:%');
        check('en', { style: 'unit', unit: 'meter', notation: 'engineering' }, 0.00012,
            'integer:120|exponentSeparator:E|exponentMinusSign:-|exponentInteger:6|literal: |unit:m');
        check('en', scientific, -12345,
            'minusSign:-|integer:1|decimal:.|fraction:235|exponentSeparator:E|exponentInteger:4');
        failures.join('\n') || 'passed'
    "#;

    check_tiers(source);
}

#[test]
fn regional_number_and_currency_separators() {
    let source = r#"
        const failures = [];
        for (const [locale, plain, money] of [
            ["en-CH", "1'234'567.5", "CHF_1'234'567.50"],
            ["de-AT", "1_234_567,5", "CHF_1.234.567,50"],
            ["fr-CH", "1'234'567,5", "1'234'567.50_CHF"],
            ["pt-CV", "1_234_567,5", "1_234_567$50_CHF"],
            ["en-EE", "1_234_567,5", "CHF_1,234,567.50"],
            ["en-SE", "1_234_567,5", "1_234_567,50_CHF"],
            ["en-PL", "1.234.567,5", "1.234.567,50_CHF"],
            ["en-DE", "1.234.567,5", "CHF_1,234,567.50"],
        ]) {
            for (const [options, expected] of [[{}, plain], [{ style: "currency", currency: "CHF" }, money]]) {
                const nf = new Intl.NumberFormat(locale, options);
                const text = nf.format(1234567.5);
                const parts = nf.formatToParts(1234567.5);
                if (text.replaceAll("\u00a0", "_") !== expected ||
                    parts.map(p => p.value).join("") !== text ||
                    parts.filter(p => p.type === "group").length !== 2 ||
                    parts.filter(p => p.type === "decimal").length !== 1) failures.push(locale + ": " + text);
            }
        }
        for (const [locale, expected] of [["en-CH", "€1,234,567.50"], ["en-PL", "€1,234,567.50"], ["de-AT", "€_1.234.567,50"]]) {
            const nf = new Intl.NumberFormat(locale, { style: "currency", currency: "EUR" });
            if (nf.format(1234567.5).replaceAll("\u00a0", "_") !== expected) failures.push(locale + " EUR");
        }
        for (const [locale, small, large] of [
            ["en-PL", "-5_CHF", "-CHF_1,5M"],
            ["en-CH", "CHF-5", "-CHF_1.5M"],
        ]) {
            const nf = new Intl.NumberFormat(locale, { style: "currency", currency: "CHF", notation: "compact" });
            for (const [value, expected] of [[-5, small], [-1500000, large]]) {
                const parts = nf.formatToParts(value);
                if (nf.format(value).replaceAll("\u00a0", "_") !== expected ||
                    parts.map(p => p.value).join("") !== nf.format(value) ||
                    !parts.some(p => p.type === "currency" && p.value === "CHF") ||
                    !parts.some(p => p.type === "minusSign") ||
                    parts.some(p => p.type === "compact") !== (value === -1500000)) failures.push(locale + " compact " + nf.format(value));
            }
        }
        for (const [amount, expected, sign] of [
            [-1234, "CHF-1'234.00", "minusSign"], [1234, "CHF+1'234.00", "plusSign"]
        ]) {
            const nf = new Intl.NumberFormat("en-CH", {
                style: "currency", currency: "CHF", signDisplay: "always", currencySign: "accounting"
            });
            const parts = nf.formatToParts(amount);
            if (nf.format(amount) !== expected || parts.map(p => p.value).join("") !== expected ||
                parts[0].type !== "currency" || parts[1].type !== sign) failures.push("Swiss sign " + nf.format(amount));
        }
        failures.join('\n') || 'passed'
    "#;
    check_tiers(source);
}

fn check_tiers(source: &str) {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        match engine.eval(source, false).unwrap() {
            Completion::Value(value) => assert_eq!(value, "passed", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}
