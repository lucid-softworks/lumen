#![cfg(feature = "temporal")]

use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn require_both_era_and_era_year_before_validating_the_identifier() {
    let source = r#"
        for (const kind of ["PlainDate", "PlainDateTime", "PlainMonthDay", "PlainYearMonth", "ZonedDateTime"]) {
            const from = fields => Temporal[kind].from({year: 2000, month: 1, day: 1, timeZone: "UTC", ...fields});
            function expectError(type, fields) {
                let got;
                try { from(fields); } catch (e) { got = e.constructor; }
                if (got !== type) throw Error(kind + ": expected " + type.name + ", got " + (got && got.name));
            }
            expectError(TypeError, {calendar: "buddhist", era: ""});
            expectError(TypeError, {calendar: "hebrew", eraYear: 2000});
            expectError(RangeError, {calendar: "buddhist", era: "", eraYear: 2000});
            from({calendar: "iso8601", era: ""});
        }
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
