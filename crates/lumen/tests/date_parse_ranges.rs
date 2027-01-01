use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn dates_that_do_not_exist_are_invalid() {
    let source = r#"
        function same(text, expected) {
            for (const actual of [Date.parse(text), new Date(text).getTime()]) {
                if (!Object.is(actual, expected)) throw new Error(`${text}: got ${actual}, expected ${expected}`);
            }
        }
        for (const text of [
            '2026-13-01', '2026-00-01', '2026-01-32', '2026-01-00',
            '2026-01-01T25:00:00Z', '2026-01-01T24:00:01Z', '2026-01-01T10:60:00Z', '2026-01-01T10:00:60Z',
            '2026-01-01T10:00:00+24:00', '2026-01-01T10:00:00+01:60',
            '2026-01-01T10:00:00+02:', '2026-01-01T24:00:00.0001Z',
            'Thu, 00 Jan 2026 10:00:00 GMT', 'Thu, 01 Jan 2026 25:00:00 GMT', 'Thu, 01 Jan 2026 10:60:00 GMT',
            'Thu, 01 Jan 2026 10:00:00 +0160', 'Thu, 01 Jan 2026 10:00:00 +2400', '14 Sep 275760 00:00:00 GMT',
            '01 Jan 1000000000 00:00:00 GMT', '01 Jan 9223372036854775807 00:00:00 GMT',
            '01 Jan 1970 9223372036854775808:00:00 GMT', '01 Jan 1970 +9223372036854775808:00:00 GMT',
            '01 Jan 1970 -9223372036854775809:00:00 GMT', '01 Jan 1970 00:00:00 +100:00',
            '01 Jan 1970 -5:00:00 GMT', '584556019-01-01 00:00:00',
        ]) same(text, NaN);

        const ten = Date.UTC(2026, 0, 1, 10);
        same('2026-01-01T10:00:00Z', ten);
        same('1970-01-01T00:00:00.000Z', 0);
        same('1969-12-31T23:59:59.999Z', -1);
        same('2024-02-29T23:59:59.123Z', Date.UTC(2024, 1, 29, 23, 59, 59, 123));
        same('2023-02-29T00:00:00.007Z', Date.UTC(2023, 2, 1, 0, 0, 0, 7));
        same('2026-01-01T24:00:00Z', Date.UTC(2026, 0, 2));
        same('2026-01-01T24:00:00.000Z', Date.UTC(2026, 0, 2));
        same('2026-01-01T24:00:00.001Z', NaN);
        same('2026-01-01T10:00:00.0x1Z', NaN);
        same('2026-01-01T10:00:00+23:59', ten - (23 * 60 + 59) * 60000);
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

#[test]
fn mail_dates_keep_their_zone_and_half_of_the_day() {
    let source = r#"
        function same(text, expected) {
            for (const actual of [Date.parse(text), new Date(text).getTime()]) {
                if (!Object.is(actual, expected)) throw new Error(`${text}: got ${actual}, expected ${expected}`);
            }
        }
        const hour = 3600000;
        const ten = Date.UTC(2026, 0, 1, 10);
        same('01 Jan 2026 10:xx:00 GMT', NaN);
        same('01 Jan 2026 10:00:xx GMT', NaN);
        same('01 Jan 2026 10:00 GMT', ten);
        // The whole offset is read, with minutes or without.
        same('01 Jan 2026 10:00:00 +02:xx', NaN);
        same('01 Jan 2026 10:00:00 +02', ten - 2 * hour);
        same('01 Jan 2026 10:00:00 -530', ten + 5.5 * hour);
        same('01 Jan 2026 10:00:00 +2', ten - 2 * hour);
        same('01 Jan 2026 10:00:00 +05:30', ten - 5.5 * hour);
        same('01 Jan 2026 10:00:00 GMT-6', ten + 6 * hour);
        same('01 Jan 2026 10:00:00 UTC+02:00', ten - 2 * hour);
        same('01 Jan 2026 UTC +0200', ten - 12 * hour);
        same('01 Jan 2026 10:00:00 GMT;', ten);
        same('"Thu, 01 Jan 2026 10:00:00 GMT"', ten);
        const localTen = new Date(2026, 0, 1, 10).getTime();
        same('Thursday - January 1, 2026 0:30 AM', new Date(2026, 0, 1, 0, 30).getTime());
        same('Jan 1, 2026 0:30 PM', new Date(2026, 0, 1, 12, 30).getTime());
        // Refused, where the 5 was lost before and the 10 taken for the day.
        same('Jan-05 2026 10 GMT', NaN);
        for (const text of [
            '01 Jan 2026 10:00:00 +', '01 Jan 2026 10:00:00 +0x', '01 Jan 2026 10:00:00 +02:60',
            '01 Jan 2026 10:00:00 +24', '01 Jan 2026 10:00:00 +00200', '01 Jan 2026 10:00:00 +1\u20ac',
            '2026-01-01 10:00+1\u20ac', '01 Jan 2026 10:00:00 GMT+0100x',
            // A zone that isn't known and a number that is left over aren't ignored either.
            '01 Jan 2026 10:00:00 CET', '01 Jan 2026 10:00 11:00', '01 Jan 2026 10 00 00 GMT',
            '01 Jan 2026 10:00:00,012 GMT', '02 Jan +0100', '01 Jan 2026 +0100',
            '01 Jan GMT -0500', '01 Jan 2026 10:00:00 Jan-PST', '01 Jan 2026 10:00:00, +0200',
            '01 Jan 2026 10:00:00 +0200)', '01 Jan 2026 10:00:00(PST)', 'GMT+2 01 Jan 2026 10:00',
            '01 Jan -1 00:00:00 GMT', '01 Jan -0000 00:00:00 GMT',
        ]) same(text, NaN);
        // A zone before the numbers says nothing, as any other word there.
        same('PST 01 Jan 2026 10:00', localTen);
        same('GMT 01 Jan 2026 10:00:00 +0200', ten - 2 * hour);
        same('Thu, 01 Jan 2026 10:00:00 GMT', ten);
        same('Thu, 01 Jan 2026 10:00:00 +0200', ten - 2 * hour);
        same('Thu, 01 Jan 2026 10:00:00 -0530', ten + 5.5 * hour);
        same('Thu, 01 Jan 2026 10:00:00 EST', ten + 5 * hour);
        same('Thu, 01 Jan 2026 10:00:00 PDT', ten + 7 * hour);
        same('Thu, 01 Jan 26 10:00:00 GMT', ten);
        same('Fri, 01 Jan 99 10:00:00 GMT', Date.UTC(1999, 0, 1, 10));
        same('Thu, 01 Jan 2026 10:00:00 GMT (PST)', ten);
        same('Thu, 01 Jan 2026 10:00:00 -0800 (a (PDT) comment)', ten + 8 * hour);
        // As in V8, a backslash doesn't keep a comment open or closed.
        same('Thu, 01 Jan 2026 10:00:00 GMT (\\) PST)', NaN);
        same('Thu, 01 Jan 2026 10:00:00 (\\() PST', localTen);
        same('01 Jan -0001 00:00:00 GMT', Date.UTC(-1, 0, 1));
        same('Thu, 01 Jan 026 10:00:00 GMT', ten);
        same('Thu, 01 Jan 00026 10:00:00 GMT', ten);
        same('Jan/ 1, 2026 10:00:00 \0 PST', localTen);
        same('01 Jan 100 00:00:00 GMT', Date.UTC(100, 0, 1));
        same('Jan 1, 2026 10:00:00 PM GMT', ten + 12 * hour);
        same('Jan 1, 2026 12:00:00 AM GMT', ten - 10 * hour);
        same('13 Sep 275760 00:00:00 GMT', 8.64e15);
        // What a Date prints reads back as the same time, also before the year 0.
        for (const text of ['2026-01-01T10:00:00Z', '-000001-01-01T00:00:00Z', '-271821-04-20T00:00:00Z']) {
            const date = new Date(text);
            same(date.toUTCString(), date.getTime());
            same(date.toString(), date.getTime());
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

#[test]
fn slash_dates_use_month_day_year_and_optional_local_time() {
    let source = r#"
        for (const [text, expected] of [
            ['3/01/2026 00:00:00', new Date(2026, 2, 1).getTime()],
            ['11/01/2026 00:00:00', new Date(2026, 10, 1).getTime()],
            ['1/2/2026 3:04:05', new Date(2026, 0, 2, 3, 4, 5).getTime()],
            [' 2/29/2024  23:59 ', new Date(2024, 1, 29, 23, 59).getTime()],
            ['1/2/2026 24:00', new Date(2026, 0, 3).getTime()],
            ['1/2/2026 24:01', NaN], ['1/2/2026 12:60', NaN],
            ['1/2/2026 00:00:60', NaN], ['1/2/2026 01:02:03:04', NaN],
            ['1/2/2026 00:00 junk', NaN], ['1/2/2026 12:', NaN],
            ['07/01/2020', new Date(2020, 6, 1).getTime()],
            [' 1/2/2026 ', new Date(2026, 0, 2).getTime()],
            ['2/29/2024', new Date(2024, 1, 29).getTime()],
            ['1/2/0049', new Date(2049, 0, 2).getTime()],
            ['1/2/0050', new Date(1950, 0, 2).getTime()],
            ['13/01/2020', NaN], ['0/1/2020', NaN], ['1/0/2020', NaN],
            ['01/32/2020', NaN], ['1//2020', NaN], ['1/1/2020/', NaN],
            ['1/1/2020x', NaN], ['1/1/+020', NaN]
        ]) {
            for (const actual of [Date.parse(text), new Date(text).getTime()]) {
                if (!Object.is(actual, expected)) throw new Error(text + ': ' + actual);
            }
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
