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
fn optional_member_tag_receiver() {
    check(
        r#"let o={tag(){return this;}}; (o?.tag)``===o && (o?.["tag"])``===o"#,
        "true",
    );
}

#[test]
fn with_tag_receiver() {
    check(
        r#"let o={tag(){return this;}},r; with(o){r=tag``;} r===o"#,
        "true",
    );
}

#[test]
fn optional_short_circuit() {
    check(
        r#"let count=0;try {(null?.tag)`${count++}`;false}catch(e){e.name==="TypeError"&&count===1}"#,
        "true",
    );
}

#[test]
fn tail_tag_receiver() {
    check(
        r#"let o={tag(){return this;}}; function f(){ "use strict";return (o?.tag)``; } f()===o"#,
        "true",
    );
}

#[test]
fn computed_super_tag_reads_prototype_after_key_expression() {
    check(
        r#"const a = { tag() { return "a"; } };
           const b = { tag() { return this === obj ? "b" : "wrong receiver"; } };
           const obj = {
               __proto__: a,
               run() { return super[(Object.setPrototypeOf(obj, b), "tag")]``; }
           };
           obj.run()"#,
        "b",
    );
}
