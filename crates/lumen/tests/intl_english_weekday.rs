#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn english_narrow_weekday_names_and_parts() {
    let source = r#"
        for (const locale of ["en-US", "en-GB"]) {
            const fmt = new Intl.DateTimeFormat(locale, {weekday:"narrow", timeZone:"UTC"});
            for (let day = 0; day < 7; day++) {
                const date = Date.UTC(2026, 11, 20 + day);
                const expected = "SMTWTFS"[day];
                const parts = fmt.formatToParts(date);
                if (fmt.format(date) !== expected || parts.length !== 1 ||
                    parts[0].type !== "weekday" || parts[0].value !== expected)
                    throw Error(locale + ": " + JSON.stringify(parts));
            }
            const short = new Intl.DateTimeFormat(locale, {weekday:"short", timeZone:"UTC"});
            if (short.format(Date.UTC(2026, 11, 20)) !== "Sun") throw Error(locale);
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
