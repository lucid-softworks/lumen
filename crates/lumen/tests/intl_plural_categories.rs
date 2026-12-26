#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn plural_categories_and_ranges() {
    let source = r#"
        const locales = ["he", "cs", "ro", "cy", "uk", "sk"];
        if (Intl.PluralRules.supportedLocalesOf(locales).join() !== locales.join())
            throw Error("supportedLocalesOf");
        function check(locale, values, expected, options) {
            const rules = new Intl.PluralRules(locale, options);
            const got = values.map(n => rules.select(n)).join(" ");
            if (got !== expected) throw Error(locale + " " + got);
            for (const category of got.split(" ")) {
                if (!rules.resolvedOptions().pluralCategories.includes(category))
                    throw Error(locale + " missing " + category);
            }
        }
        check("ru", [2,5,11,12,21,22,-23,1.1], "few many many many one few few other");
        check("uk", [1,2,5,21,1.5], "one few many one other");
        check("sk", [1,2,5,1.5], "one few other many");
        check("ru", [1,2], "one few", {minimumFractionDigits:1, trailingZeroDisplay:"stripIfInteger"});
        check("he", [0.5,1,2,3], "one one two other");
        check("cs", [1,2,4,5,1.5], "one few few other many");
        check("ro", [0,1,2,19,20,101,1.5], "few one few few other few few");
        check("cy", [0,1,2,3,4,6], "zero one two few other many");
        check("ar", [0,1,2,3,10,11,100,103,3.1], "zero one two few few many other few other");
        check("sr", [2,1.1,21.1,2.12,1.22], "few one one other few");
        check("sr", [1.1], "other", {minimumFractionDigits:2});
        for (const l of ["it","es","pt"]) check(l,[1e6,2e6,1000001],"many many other");
        check("en", [1,2,3,4,11,12,13,21,22,23,2.1],
              "one two few other other other other one two few other", {type:"ordinal"});
        check("en", [1.2], "one", {notation:"compact", maximumFractionDigits:0});
        check("pt-PT", [1], "other", {minimumFractionDigits:1});
        check("pt-BR", [0,1.5], "one one");
        for (const [l,a,b,want] of [["en",0,1,"other"],["ru",1,2,"few"],["ro",1,2,"few"]]) {
            if (new Intl.PluralRules(l).selectRange(a,b) !== want) throw Error(l);
        }
        const rounded = new Intl.PluralRules("ru", {maximumFractionDigits:0});
        if (rounded.selectRange(1,1.6) !== "few") throw Error("rounded range");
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
