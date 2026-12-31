#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn english_date_time_join() {
    let source = r#"
        const date = Date.UTC(2022, 2, 5, 15, 4);
        for (const [options, expected] of [
            [{dateStyle:"long",timeStyle:"short"}, "March 5, 2022 at 3:04 PM"],
            [{dateStyle:"full",timeStyle:"short"}, "Saturday, March 5, 2022 at 3:04 PM"],
            [{month:"long",day:"numeric",hour:"numeric"}, "March 5 at 3 PM"],
            [{month:"long",year:"numeric",hour:"numeric"}, "March 2022 at 3 PM"],
            [{month:"long",year:"numeric",timeZoneName:"short"}, "March 2022 at UTC"],
            [{month:"short",year:"numeric",timeZoneName:"short"}, "Mar 2022, UTC"],
            [{month:"short",day:"numeric",hour:"numeric"}, "Mar 5, 3 PM"],
            [{month:"long",hour:"numeric",timeZoneName:"short"}, "March at 3 PM UTC"],
        ]) {
            const f = new Intl.DateTimeFormat("en-US", {timeZone:"UTC", ...options});
            const parts = f.formatToParts(date);
            if (f.format(date) !== expected || parts.map(p => p.value).join("").replaceAll("\u202f", " ") !== expected)
                throw Error(JSON.stringify(parts) + " expected " + expected);
            if (expected.includes(" at ") && !parts.some(p => p.type === "literal" && p.value === " at "))
                throw Error("missing connector literal");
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
