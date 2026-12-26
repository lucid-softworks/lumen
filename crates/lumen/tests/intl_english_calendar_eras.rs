#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn english_calendar_eras() {
    let source = r#"
        const date = Date.UTC(2022, 2, 5);
        for (const [calendar, numeric, named] of [
            ["buddhist", "3/5/2565 BE", "March 2565 BE"],
            ["japanese", "3/5/4 R", "March 4 Reiwa"],
            ["roc", "3/5/111 Minguo", "March 111 Minguo"],
            ["islamic-civil", "8/1/1443 AH", "Shaʻban 1443 AH"],
            ["persian", "12/14/1400 AP", "Esfand 1400 AP"]
        ]) {
            check({calendar}, numeric, true);
            check({calendar, month:"long", year:"numeric"}, named, true);
            const month = new Intl.DateTimeFormat("en-US", {calendar, month:"long", timeZone:"UTC"});
            if (month.formatToParts(date).some(p => p.type === "era")) throw Error(calendar);
        }
        check({calendar:"gregory"}, "3/5/2022", false);
        check({calendar:"japanese", month:"numeric", year:"numeric"}, "3/4 R", true);
        check({calendar:"japanese", year:"numeric"}, "4 Reiwa", true);
        check({calendar:"japanese", era:"short"}, "3/5/4 Reiwa", true);
        function check(options, expected, era) {
            const f = new Intl.DateTimeFormat("en-US", {...options, timeZone:"UTC"});
            const parts = f.formatToParts(date);
            if (f.format(date) !== expected || parts.map(p => p.value).join("") !== expected ||
                parts.some(p => p.type === "era") !== era) throw Error(JSON.stringify(parts));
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
