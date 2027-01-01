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
