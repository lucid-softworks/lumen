//! DateTimeFormat longOffset is a localized numeric offset, not a location or metazone name.
#![cfg(feature = "intl")]

use lumen::{Completion, Engine};

const LABEL: &str = r#"
    const label = (timeZone, date, locale = 'en-US') =>
        new Intl.DateTimeFormat(locale, { timeZone, timeZoneName: 'longOffset' })
            .formatToParts(new Date(date)).find(p => p.type === 'timeZoneName').value;
"#;

fn check(script: &str, expected: &str) {
    match Engine::new()
        .eval(&format!("{LABEL}{script}"), false)
        .expect("valid JS")
    {
        Completion::Value(v) => assert_eq!(v, expected),
        Completion::Throw { name, message } => panic!("{name}: {message}"),
    }
}

#[test]
fn named_zones_use_the_offset_at_the_instant() {
    check(
        r#"
        [label('Asia/Tokyo', 0),
         label('Asia/Singapore', '1981-12-31T15:59:59.999Z'),
         label('Asia/Singapore', '1981-12-31T16:00:00Z'),
         label('America/St_Johns', '2026-07-01T12:00:00Z'),
         label('Europe/Paris', '1900-01-01T00:00:00Z')].join('|')
    "#,
        "GMT+09:00|GMT+07:30|GMT+08:00|GMT-02:30|GMT+00:09:21",
    );
}

#[test]
fn fixed_and_zero_offsets_are_numeric_and_localized() {
    check(
        r#"
        [label('UTC', 0), label('-00:00', 0), label('+05:45', 0),
         label('-03:30', 0, 'fr'), label('+05:45', 0, 'sl'),
         label('-03:30', 0, 'ar-u-nu-arab')].join('|')
    "#,
        "GMT+00:00|GMT+00:00|GMT+05:45|UTC−03:30|GMT +05.45|غرينتش-٠٣:٣٠",
    );
}

#[test]
fn range_endpoints_follow_their_own_offset() {
    check(
        r#"
        new Intl.DateTimeFormat('en-US', {
            timeZone: 'Europe/London', timeZoneName: 'longOffset', month: 'numeric', hour: 'numeric'
        }).formatRangeToParts(new Date('2026-01-01T12:00Z'), new Date('2026-07-01T12:00Z'))
            .filter(p => p.type === 'timeZoneName').map(p => p.source + ':' + p.value).join('|')
    "#,
        "startRange:GMT+00:00|endRange:GMT+01:00",
    );
}
