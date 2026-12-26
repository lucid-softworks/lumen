#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn currency_regions_and_minor_units() {
    let source = r#"
        for (const [locale, currency, value, expected] of [
            ["en-US", "KRW", 1234, "₩1,234"], ["ko-KR", "KRW", 1234, "₩1,234"],
            ["en-US", "HKD", 1234.5, "HK$1,234.50"], ["en-SG", "SGD", 1234.5, "$1,234.50"],
            ["en-SG", "USD", 1234.5, "US$1,234.50"], ["en-GB", "USD", 1234.5, "US$1,234.50"],
            ["en-US", "USD", 5, "$5.00"], ["zh-CN", "CNY", 1234.5, "¥1,234.50"],
            ["pt-BR", "EUR", 1234.5, "€\u00a01.234,50"], ["pt-PT", "EUR", 5, "5,00\u00a0€"],
            ["nl", "EUR", 1234.5, "€\u00a01.234,50"], ["sr", "EUR", 5, "5,00\u00a0€"],
            ["de-CH", "USD", 1234.5, "$\u00a01'234.50"],
            ["de-CH", "EUR", 5, "EUR\u00a05.00"], ["de-DE", "EUR", 5, "5,00\u00a0€"]
        ]) {
            const f = new Intl.NumberFormat(locale, {style:"currency", currency});
            const parts = f.formatToParts(value);
            if (f.format(value) !== expected || parts.map(p => p.value).join("") !== expected ||
                parts.filter(p => p.type === "currency").length !== 1 ||
                !parts.some(p => p.type === "integer"))
                throw Error(locale + " " + currency + " " + JSON.stringify(parts));
        }
        for (const [currency, digits] of [["TWD",2], ["BIF",0], ["CLF",4], ["UYI",0], ["UYW",4]]) {
            const f = new Intl.NumberFormat("en", {style:"currency", currency});
            const o = f.resolvedOptions();
            if (o.minimumFractionDigits !== digits || o.maximumFractionDigits !== digits)
                throw Error(currency);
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
