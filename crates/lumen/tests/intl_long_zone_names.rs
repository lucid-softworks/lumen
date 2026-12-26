#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn long_zone_names_preserve_location() {
    let source = r#"
        for (const [timeZone, winter, summer] of [
            ["Asia/Singapore", "Singapore Standard Time"],
            ["Asia/Kuala_Lumpur", "Malaysia Time"],
            ["Europe/London", "Greenwich Mean Time", "British Summer Time"],
            ["Asia/Seoul", "Korean Standard Time"]
        ]) {
            const f = new Intl.DateTimeFormat("en-US", {timeZone, timeZoneName:"long"});
            if (f.resolvedOptions().timeZone !== timeZone) throw Error(timeZone);
            for (const [month, name] of [[11, winter], [6, summer || winter]]) {
                const date = Date.UTC(2026, month, 24, 3, 5, 9);
                const parts = f.formatToParts(date);
                if (parts.find(p => p.type === "timeZoneName").value !== name ||
                    f.format(date) !== parts.map(p => p.value).join(""))
                    throw Error(timeZone + " " + JSON.stringify(parts));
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
