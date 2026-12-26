#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn english_partial_weekdays() {
    let source = r#"
        const date = Date.UTC(2022, 2, 5, 15, 4);
        for (const [options, expected] of [
            [{weekday:"long",month:"long"}, "March Saturday"],
            [{weekday:"long",year:"numeric"}, "2022 Saturday"],
            [{weekday:"long",month:"long",year:"numeric"}, "March 2022 Saturday"],
            [{weekday:"long",day:"numeric"}, "5 Saturday"],
            [{weekday:"long",day:"numeric",year:"numeric"}, "5 Saturday 2022"],
            [{weekday:"short",month:"numeric",year:"numeric"}, "3/2022 Sat"],
            [{weekday:"long",month:"long",day:"numeric"}, "Saturday, March 5"],
            [{weekday:"short",day:"2-digit",year:"2-digit"}, "05 Sat 22"],
        ]) {
            const f = new Intl.DateTimeFormat("en-US", {timeZone:"UTC", ...options});
            const parts = f.formatToParts(date);
            if (f.format(date) !== expected || parts.map(p => p.value).join("") !== expected)
                throw Error(JSON.stringify(parts) + " expected " + expected);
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
