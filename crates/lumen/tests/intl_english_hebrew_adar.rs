#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn english_hebrew_adar() {
    let source = r#"
        const opts = {calendar:"hebrew", timeZone:"UTC"};
        const full = new Intl.DateTimeFormat("en-US", {...opts, dateStyle:"long"});
        const month = new Intl.DateTimeFormat("en-US", {...opts, month:"long"});
        for (const [year, index, name, expected] of [
            [2022, 2, "Adar II", "2 Adar II 5782"],
            [2022, 1, "Adar I", "4 Adar I 5782"],
            [2022, 3, "Nisan", "4 Nisan 5782"],
            [2023, 2, "Adar", "12 Adar 5783"]
        ]) {
            const date = Date.UTC(year, index, 5);
            const parts = full.formatToParts(date);
            if (full.format(date) !== expected || month.format(date) !== name ||
                parts.map(p => p.type).join() !== "day,literal,month,literal,year" ||
                parts[2].value !== name || parts.map(p => p.value).join("") !== expected)
                throw Error(JSON.stringify(parts));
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
