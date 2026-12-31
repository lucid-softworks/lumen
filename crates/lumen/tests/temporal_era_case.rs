#![cfg(feature = "temporal")]

use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn era_identifiers_are_case_sensitive_in_property_bags() {
    let source = r#"
        function rejectCase(label, call) {
            let error;
            try { call(); } catch (e) { error = e; }
            if (!(error instanceof RangeError)) throw Error(label + ": expected RangeError");
        }
        for (const kind of ["PlainDate", "PlainDateTime", "PlainMonthDay", "PlainYearMonth", "ZonedDateTime"]) {
            const from = era => Temporal[kind].from({calendar: "buddhist", era, eraYear: 2543, month: 2, day: 3, timeZone: "UTC"});
            const value = from("be");
            rejectCase(kind + ".from", () => from("Be"));
            rejectCase(kind + ".with", () => value.with({era: "BE", eraYear: 2543}));
        }
        const monthDay = Temporal.PlainMonthDay.from({calendar: "buddhist", year: 2543, month: 2, day: 3});
        rejectCase("toPlainDate", () => monthDay.toPlainDate({era: "BE", eraYear: 2543}));
        const relativeTo = {calendar: "buddhist", era: "BE", eraYear: 2543, month: 2, day: 3};
        rejectCase("relativeTo", () => Temporal.Duration.from({months: 1}).total({unit: "days", relativeTo}));
        "passed"
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(source, false).unwrap() {
            Completion::Value(result) => assert_eq!(result, "passed", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}
