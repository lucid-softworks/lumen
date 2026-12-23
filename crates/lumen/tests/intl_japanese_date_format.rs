//! Japanese full dates render the era, the first era year as 元, and localized weekdays.
#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn japanese_full_date_first_reiwa_year() {
    let source = r#"
        function checkEval(v, want) { if (String(v) !== want) throw Error("got " + String(v) + ", expected " + want); }
        const dt = new Intl.DateTimeFormat("ja-JP-u-ca-japanese-nu-arab", {dateStyle: "full", timeZone: "UTC"});
        checkEval(dt.format(Date.UTC(2019, 4, 1)), "令和元年٥月١日水曜日");
        checkEval(new Intl.DateTimeFormat("ja-JP-u-ca-japanese", {dateStyle: "long", timeZone: "UTC"}).format(Date.UTC(2019, 4, 1)), "令和元年5月1日");
        checkEval(new Intl.DateTimeFormat("ja-JP-u-ca-japanese", {dateStyle: "medium", timeZone: "UTC"}).format(Date.UTC(2019, 4, 1)), "令和元年5月1日");
        checkEval(new Intl.DateTimeFormat("ja-JP", {year: "numeric", month: "numeric", day: "numeric", weekday: "long", timeZone: "UTC"}).format(Date.UTC(2019, 4, 1)), "2019/5/1水曜日");
        checkEval(new Intl.DateTimeFormat("ja-JP", {year: "numeric", month: "long", day: "numeric", weekday: "short", timeZone: "UTC"}).format(Date.UTC(2019, 4, 1)), "2019年5月1日(水)");
        checkEval(new Intl.DateTimeFormat("ja-JP-u-ca-japanese", {dateStyle: "full", timeZone: "UTC"}).format(new Date("0001-01-01T00:00:00Z")), "西暦1年1月1日月曜日");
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
