//! The offset in a time-zone name is the one in effect at the formatted instant.
#![cfg(feature = "intl")]

use lumen::{Completion, Engine};

fn assert_labels(script: &str, expected: &str) {
    match Engine::new().eval(script, false).expect("valid JS") {
        Completion::Value(value) => assert_eq!(value, expected),
        Completion::Throw { name, message } => panic!("{name}: {message}"),
    }
}

const LABEL: &str = r#"
    const label = (timeZone, date, timeZoneName = 'shortOffset') =>
        new Intl.DateTimeFormat('en-US', { timeZone, timeZoneName, hour: 'numeric' })
            .formatToParts(new Date(date))
            .find(part => part.type === 'timeZoneName').value;
"#;

#[test]
fn offset_follows_changes_to_standard_time() {
    // Singapore moved from UTC+07:30 to UTC+08:00 at 1981-12-31T16:00:00Z.
    assert_labels(
        &format!(
            "{LABEL}
            [label('Asia/Singapore', '1981-12-31T15:59:59.999Z'),
             label('Asia/Singapore', '1981-12-31T16:00:00Z'),
             label('Asia/Singapore', '2026-12-24T03:05:09Z'),
             label('Asia/Singapore', '2026-12-24T03:05:09Z', 'short'),
             label('Asia/Kuala_Lumpur', '2026-12-24T03:05:09Z'),
             label('Pacific/Kiritimati', '2026-12-24T03:05:09Z'),
             label('Pacific/Apia', '2026-12-24T03:05:09Z')].join(',')"
        ),
        "GMT+7:30,GMT+8,GMT+8,GMT+8,GMT+8,GMT+14,GMT+13",
    );
}

#[test]
fn offset_follows_daylight_saving_time() {
    assert_labels(
        &format!(
            "{LABEL}
            [label('America/New_York', '2026-01-01T12:00:00Z'),
             label('America/New_York', '2026-07-01T12:00:00Z'),
             label('America/St_Johns', '2026-07-01T12:00:00Z'),
             label('Europe/London', '2026-01-01T12:00:00Z'),
             label('Europe/London', '2026-07-01T12:00:00Z')].join(',')"
        ),
        "GMT-5,GMT-4,GMT-2:30,GMT,GMT+1",
    );
}

#[test]
fn each_end_of_a_range_has_its_own_offset() {
    assert_labels(
        r#"
        new Intl.DateTimeFormat('en-US', {
            timeZone: 'America/New_York', timeZoneName: 'shortOffset', month: 'numeric', hour: 'numeric'
        }).formatRangeToParts(new Date('2026-01-01T12:00Z'), new Date('2026-07-01T12:00Z'))
            .filter(part => part.type === 'timeZoneName')
            .map(part => `${part.source} ${part.value}`).join(',')
        "#,
        "startRange GMT-5,endRange GMT-4",
    );
}

#[test]
#[cfg(feature = "temporal")]
fn zoned_date_time_uses_its_own_instant() {
    assert_labels(
        r#"
        Temporal.ZonedDateTime.from('2026-07-01T08:00[America/New_York]')
            .toLocaleString('en-US', { timeZoneName: 'shortOffset' })
        "#,
        "7/1/2026, 8:00:00 AM GMT-4",
    );
}

#[test]
fn resolved_time_zone_keeps_the_requested_name() {
    assert_labels(
        "new Intl.DateTimeFormat('en-US', { timeZone: 'Asia/Singapore' }).resolvedOptions().timeZone",
        "Asia/Singapore",
    );
}
