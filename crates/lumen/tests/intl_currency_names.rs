#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn currency_names_follow_displayed_digits() {
    let source = r#"
        for (const [locale, currency, value, expected, options] of [
            ["en", "USD", 5, "5.00 US dollars"],
            ["en", "USD", 1, "1.00 US dollars"],
            ["en", "USD", 1, "1 US dollar", {trailingZeroDisplay:"stripIfInteger"}],
            ["en", "USD", 1000, "1K US dollars", {notation:"compact"}],
            ["en", "USD", -1.2, "-1 US dollar", {maximumFractionDigits:0}],
            ["en", "EUR", 1234.5, "1,234.50 euros"],
            ["en", "JPY", 1, "1 Japanese yen"],
            ["en", "KWD", 5, "5.000 Kuwaiti dinars"],
            ["de", "USD", 5, "5,00 US-Dollar"],
            ["fr", "EUR", 1.5, "1,50 euro"],
            ["fr", "EUR", 1.999, "2,00 euros"],
            ["en", "USD", 1200, "1.2K US dollars", {notation:"compact"}]
        ]) {
            const f = new Intl.NumberFormat(locale, {
                style:"currency", currency, currencyDisplay:"name", ...options
            });
            const parts = f.formatToParts(value);
            const end = parts.length - 1;
            if (f.format(value) !== expected || parts.map(p => p.value).join("") !== expected ||
                parts[end].type !== "currency" || parts[end-1].type !== "literal" ||
                parts[end-1].value !== " " || parts[end].value !== expected.slice(expected.indexOf(" ")+1))
                throw Error(expected + " " + JSON.stringify(parts));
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
