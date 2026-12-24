#![cfg(feature = "temporal")]

use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn temporal_json_uses_the_internal_calendar_in_auto_mode() {
    let script = r#"
        function check(actual, expected) {
            if (actual !== expected) throw new Error(actual + ' !== ' + expected);
        }
        for (const cal of ['iso8601', 'gregory', 'japanese']) {
            const cases = [
                [new Temporal.PlainDate(2000, 5, 2, cal), '2000-05-02'],
                [new Temporal.PlainDateTime(2000, 5, 2, 3, 4, 5, 6, 7, 8, cal),
                    '2000-05-02T03:04:05.006007008'],
                [new Temporal.ZonedDateTime(123456789n, '+05:30', cal),
                    '1970-01-01T05:30:00.123456789+05:30[+05:30]']
            ];
            for (const [value, base] of cases) {
                const expected = cal === 'iso8601' ? base : base + '[u-ca=' + cal + ']';
                check(value.toString({ calendarName: 'never' }), base);
                check(value.toString({ calendarName: 'always' }), base + '[u-ca=' + cal + ']');
                check(value.toString({ calendarName: 'critical' }), base + '[!u-ca=' + cal + ']');
                check(value.toJSON(), expected);
                Object.defineProperty(value, 'calendarId', { get() { throw new Error('calendarId'); } });
                value.toString = () => { throw new Error('toString'); };
                check(value.toJSON({ calendarName: 'never' }), expected);
                check(JSON.stringify({ date: value }), '{"date":"' + expected + '"}');
            }
        }
        'ok'
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(script, false).expect("valid Temporal script") {
            Completion::Value(value) => assert_eq!(value, "ok", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}
