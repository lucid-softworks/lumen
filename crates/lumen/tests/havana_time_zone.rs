//! IANA tzdb 2026f: Cuba stayed at UTC-04 over the winter of 2026–27.
#![cfg(feature = "intl")]

use lumen::{Completion, Engine};

#[test]
fn havana_skips_the_2026_fallback_but_resumes_in_2027() {
    let script = r#"
        const f = new Intl.DateTimeFormat('en-GB', {
            timeZone: 'America/Havana', hourCycle: 'h23', hour: '2-digit', minute: '2-digit'
        });
        ['2026-11-01T04:59Z','2026-11-01T05:00Z','2026-12-01T12:00Z',
         '2027-03-14T04:59Z','2027-03-14T05:00Z','2027-11-07T04:59Z','2027-11-07T05:00Z']
            .map(t => f.format(new Date(t))).join(',')
    "#;
    match Engine::new().eval(script, false).expect("valid JS") {
        Completion::Value(value) => assert_eq!(value, "00:59,01:00,08:00,00:59,01:00,00:59,00:00"),
        Completion::Throw { name, message } => panic!("{name}: {message}"),
    }
}
