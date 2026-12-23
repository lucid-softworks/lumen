#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

fn check(source: &str, expected: &str) {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(source, false).expect("parse") {
            Completion::Value(v) => assert_eq!(v, expected, "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}

#[test]
fn empty_preferences() {
    check(
        r#"let co=new Intl.Locale("und-u-co").getCollations(),nu=new Intl.Locale("und-u-nu").getNumberingSystems(); co.length===1&&co[0]===""&&nu.length===1&&nu[0]==="""#,
        "true",
    );
}

#[test]
fn explicit_nonempty_preferences() {
    check(
        r#"new Intl.Locale("en-u-co-emoji-nu-arab").getCollations()[0]==="emoji"&&new Intl.Locale("en-u-nu-arab").getNumberingSystems()[0]==="arab""#,
        "true",
    );
}
