#![cfg(feature = "temporal")]

use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn temporal_json_preserves_non_iso_calendar() {
    let source = r#"
        function same(actual, expected) {
            if (actual !== expected) throw new Error('got ' + actual + ', expected ' + expected);
        }
        function check(value, expected) {
            same(value.toJSON(), expected);
            same(value.toJSON({calendarName: 'never'}), expected);
            same(JSON.stringify({date: value}), '{"date":"' + expected + '"}');
            value.toString = function () { throw new Error('unexpected toString'); };
            same(value.toJSON(), expected);
        }
        for (const calendar of ['iso8601', 'gregory', 'japanese']) {
            const suffix = calendar === 'iso8601' ? '' : '[u-ca=' + calendar + ']';
            check(new Temporal.PlainDate(2000, 5, 2, calendar), '2000-05-02' + suffix);
            check(new Temporal.PlainDateTime(2000, 5, 2, 12, 34, 56, 123, 456, 789, calendar),
                '2000-05-02T12:34:56.123456789' + suffix);
            check(new Temporal.ZonedDateTime(957247200123456789n, '+05:30', calendar),
                '2000-05-02T11:30:00.123456789+05:30[+05:30]' + suffix);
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
