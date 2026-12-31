#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn localized_number_symbols_round_trip_through_parts() {
    let source = r#"
        for (const [locale, expected] of [
            ["sv", "1\u00a0234\u00a0567,5"], ["ru", "1\u00a0234\u00a0567,5"],
            ["sl", "1.234.567,5"], ["sr", "1.234.567,5"], ["ln", "1.234.567,5"],
            ["fr", "1\u202f234\u202f567,5"]
        ]) {
            const nf = new Intl.NumberFormat(locale);
            const parts = nf.formatToParts(1234567.5);
            if (nf.format(1234567.5) !== expected || parts.map(p => p.value).join("") !== expected)
                throw Error(locale + " separators");
        }
        for (const [locale, exp] of [["sv", "×10^"], ["sl", "e"]]) {
            if (new Intl.NumberFormat(locale).format(-5) !== "−5") throw Error(locale + " minus");
            const nf = new Intl.NumberFormat(locale, { notation: "scientific" });
            const parts = nf.formatToParts(-0.00012);
            const expected = "−1,2" + exp + "−4";
            if (nf.format(-0.00012) !== expected || parts.map(p => p.value).join("") !== expected ||
                parts.map(p => p.type).join() !==
                "minusSign,integer,decimal,fraction,exponentSeparator,exponentMinusSign,exponentInteger")
                throw Error(locale + " exponent");
            if (nf.format(12000) !== "1,2" + exp + "4") throw Error(locale + " positive exponent");
        }
        const money = new Intl.NumberFormat("sv", {
            style: "currency", currency: "SEK", currencyDisplay: "code", notation: "compact"
        });
        const parts = money.formatToParts(-5);
        if (parts.map(p => p.type).join() !== "minusSign,integer,literal,currency" ||
            parts.map(p => p.value).join("") !== money.format(-5) ||
            parts[0].value !== "−" || parts[3].value !== "SEK")
            throw Error("Swedish compact currency sign and suffix");
        "passed"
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
