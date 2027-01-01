//! A fresh process per time zone keeps the test runner's environment untouched.
use std::{
    io::Write,
    process::{Command, Stdio},
};

fn check(tz: &str, script: &str, expected: &str) {
    let exe = std::env::var_os("NEXTEST_BIN_EXE_lumen")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_lumen").into());
    let mut child = Command::new(exe)
        .env("TZ", tz)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(script.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), expected);
}

#[test]
fn historic_offsets_keep_seconds_across_local_operations() {
    check(
        "Asia/Kathmandu",
        r#"
        const made = new Date(1919, 11, 31, 23, 59, 59);
        const parsed = new Date("1919-12-31T23:59:59");
        const set = new Date("1919-12-31T23:59:00");
        set.setSeconds(59);
        console.log(made.toISOString(), made.getMinutes(), made.getSeconds(),
                    +made === +parsed, +made === +set, Date.parse(made.toString()) === +made);
        "#,
        "1919-12-31T18:18:43.000Z 59 59 true true true",
    );
}

#[cfg(feature = "intl")]
#[test]
fn recurring_offsets_continue_after_the_last_transition() {
    check(
        "Europe/Berlin",
        r#"
        const summer = new Date("2038-07-01T12:00Z");
        const fmt = new Intl.DateTimeFormat("en-US", {hour: "2-digit", minute: "2-digit", hourCycle: "h23"});
        console.log(summer.getTimezoneOffset(), new Date(2038, 6, 1, 12).toISOString(),
                    fmt.format(summer), new Date(2039, 0, 1).getTimezoneOffset(),
                    new Date(2100, 6, 1).getTimezoneOffset());
        "#,
        "-120 2038-07-01T10:00:00.000Z 14:00 -60 -120",
    );
}

#[test]
fn southern_half_hour_transitions_are_not_whole_hour_shifts() {
    check(
        "Australia/Lord_Howe",
        r#"
        const gap = new Date(2038, 9, 3, 2, 15);
        const fold = new Date(2038, 3, 4, 1, 45);
        console.log(gap.toISOString(), gap.getMinutes(), fold.toISOString(),
                    new Date(2038, 6, 1).getTimezoneOffset());
        "#,
        "2038-10-02T15:45:00.000Z 45 2038-04-03T14:45:00.000Z -630",
    );
}

#[cfg(feature = "temporal")]
#[test]
fn temporal_transitions_cross_the_end_of_the_table_in_both_directions() {
    check(
        "Europe/Berlin",
        r#"
        const d = Temporal.ZonedDateTime.from("2038-01-01T10:00[Europe/Berlin]");
        const next = d.getTimeZoneTransition("next");
        const prev = next.getTimeZoneTransition("previous");
        console.log(next.toInstant().toString(), prev.toInstant().toString(),
                    next.getTimeZoneTransition("next").toInstant().toString());
        "#,
        "2038-03-28T01:00:00Z 2037-10-25T01:00:00Z 2038-10-31T01:00:00Z",
    );
}

#[test]
fn utc_override_preserves_the_utc_string() {
    check(
        "UTC",
        "console.log(new Date(0).toString());",
        "Thu Jan 01 1970 00:00:00 GMT+0000 (Coordinated Universal Time)",
    );
}

#[cfg(feature = "temporal")]
#[test]
fn temporal_now_preserves_the_system_identifier() {
    check(
        "Europe/Berlin",
        "console.log(Temporal.Now.timeZoneId(), Temporal.Now.zonedDateTimeISO().timeZoneId);",
        "Europe/Berlin Europe/Berlin",
    );
}

#[cfg(feature = "intl")]
#[test]
fn date_and_intl_use_the_same_default_zone() {
    check(
        "Europe/Berlin",
        r#"
        const d = new Date(0);
        const summer = new Date("2026-07-01T12:00Z");
        const fmt = new Intl.DateTimeFormat("en-GB", { hour: "2-digit", minute: "2-digit", hourCycle: "h23" });
        const utc = new Intl.DateTimeFormat("en-GB", { hour: "2-digit", minute: "2-digit", hourCycle: "h23", timeZone: "UTC" });
        console.log(d.getTimezoneOffset(), fmt.resolvedOptions().timeZone, summer.getTimezoneOffset(),
                    fmt.format(summer), utc.format(summer), d.getUTCHours(), d.getHours());
        "#,
        "-60 Europe/Berlin -120 14:00 12:00 0 1",
    );
}

#[test]
fn local_times_use_the_offset_before_a_gap_or_fold() {
    check(
        "America/New_York",
        r#"
        const spring = new Date(2026, 2, 8, 2, 30);
        const fall = new Date("2026-11-01T01:30");
        const d = new Date("2026-03-07T12:00");
        const start = d.getTime();
        d.setDate(d.getDate() + 1);
        console.log(spring.toISOString(), spring.getHours(), fall.toISOString(),
                    (d - start) / 3600000, d.getHours(), Date.parse(d.toString()) === +d);
        "#,
        "2026-03-08T07:30:00.000Z 3 2026-11-01T05:30:00.000Z 23 12 true",
    );
}

#[test]
fn local_parsing_leaves_date_only_and_explicit_offsets_alone() {
    check(
        "Asia/Kathmandu",
        r#"
        const d = new Date("2026-01-01T00:00");
        const same = Date.parse("2026-01-01T00:00+05:45") === +d;
        d.setUTCHours(0);
        console.log(d.toISOString(), d.getHours(), d.getMinutes(), same,
                    Date.parse("2026-01-01") === Date.UTC(2026, 0, 1),
                    Number.isNaN(new Date(NaN).getTimezoneOffset()));
        "#,
        "2025-12-31T00:15:00.000Z 6 0 true true true",
    );
}
