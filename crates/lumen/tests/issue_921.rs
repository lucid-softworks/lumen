#![cfg(feature = "intl")]

use lumen::{Completion, Engine};

#[test]
fn locale_numbering_systems_follow_language_and_region() {
    let src = r#"
        const systems = (tag, options) => new Intl.Locale(tag, options).getNumberingSystems();
        JSON.stringify([
            systems("ar"), systems("ar-SA"), systems("hi"), systems("en"),
            systems("ar-u-nu-deva"), systems("ar-SA", { numberingSystem: "latn" })
        ]);
    "#;
    let expected = r#"[["latn","arab"],["arab"],["latn","deva"],["latn"],["deva"],["latn"]]"#;
    match Engine::new().eval(src, false).expect("parse") {
        Completion::Value(value) => assert_eq!(value, expected),
        Completion::Throw { name, message } => panic!("{name}: {message}"),
    }
}
