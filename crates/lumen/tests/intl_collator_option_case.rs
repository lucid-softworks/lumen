#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn collation_option_case_does_not_change_locale_negotiation() {
    let script = r#"
        function expect(actual, expected) {
            if (actual !== expected) throw new Error(actual + " !== " + expected);
        }
        for (const [locale, value, expected] of [
            ["de", "phonebk", "phonebk"],
            ["de", "PHONEBK", "phonebk"],
            ["de", "PhOnEbK", "phonebk"],
            ["de-u-co-emoji", "PHONEBK", "phonebk"],
            ["zh", "StRoKe", "stroke"],
            ["en", "PHONEBK", "default"],
            ["de", "UNKNOWN", "default"],
            ["de", "STANDARD", "default"]
        ]) {
            const c = new Intl.Collator(locale, { collation: value, sensitivity: "base" });
            expect(c.resolvedOptions().collation, expected);
            if (expected === "phonebk") expect(c.compare("ä", "ae"), 0);
        }
        expect(new Intl.Collator("de", { usage: "search", collation: "PHONEBK" })
            .resolvedOptions().collation, "default");
        expect(new Intl.Collator("de-u-co-phonebk", { collation: "PHONEBK" })
            .resolvedOptions().locale, "de-u-co-phonebk");

        let calls = "";
        const options = {
            get collation() {
                calls += "get ";
                return { toString() { calls += "string "; return "PhOnEbK"; } };
            },
            get numeric() { calls += "numeric"; return true; }
        };
        expect(new Intl.Collator("de", options).resolvedOptions().collation, "phonebk");
        expect(calls, "get string numeric");
        "passed"
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(script, false).unwrap() {
            Completion::Value(result) => assert_eq!(result, "passed", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}
