#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn german_weekday_and_named_month_parts() {
    let source = r#"
        const date = Date.UTC(2022, 11, 24);
        const options = {weekday: "short", day: "numeric", month: "long", timeZone: "UTC"};
        const fmt = new Intl.DateTimeFormat("de", options);
        const parts = fmt.formatToParts(date).map(p => p.type + "=" + p.value);
        const withYear = new Intl.DateTimeFormat("de-DE", {...options, year: "numeric"});
        const standalone = new Intl.DateTimeFormat("de", {weekday: "short", timeZone: "UTC"});
        [fmt.format(date), parts.join("|"), withYear.format(date), standalone.format(date),
         new Intl.DateTimeFormat("de", {...options, weekday: "long"}).format(date),
         new Intl.DateTimeFormat("de", {...options, weekday: "narrow"}).format(date)].join("/")
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(source, false).unwrap() {
            Completion::Value(value) => assert_eq!(
                value,
                concat!(
                    "Sa., 24. Dezember/weekday=Sa.|literal=, |day=24|literal=. |month=Dezember/",
                    "Sa., 24. Dezember 2022/Sa/Samstag, 24. Dezember/S, 24. Dezember"
                ),
                "{tier:?}"
            ),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}
