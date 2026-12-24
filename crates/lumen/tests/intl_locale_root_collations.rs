#![cfg(feature = "intl")]

use lumen::{Completion, Engine};

#[test]
fn unavailable_languages_use_root_collations_unless_overridden() {
    let source = r#"
        for (const tag of ["und", "und-Latn-US-u-nu-latn", "qga-DE", "abcdefgh"]) {
            const actual = new Intl.Locale(tag).getCollations().join(",");
            if (actual !== "emoji,eor") throw Error(tag + ": " + actual);
        }
        const locale = new Intl.Locale("abcdefgh-u-co-phonebk");
        locale.getCollations().join(",") === "phonebk" &&
            new Intl.Locale("und-u-co").getCollations()[0] === "";
    "#;
    match Engine::new().eval(source, false).expect("parse") {
        Completion::Value(value) => assert_eq!(value, "true"),
        Completion::Throw { name, message } => panic!("{name}: {message}"),
    }
}
