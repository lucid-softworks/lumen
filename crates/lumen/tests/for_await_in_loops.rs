use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn for_await_parses_inside_any_loop() {
    let source = r#"
        const seen = [];
        async function* numbers() { yield 1; yield 2; }
        async function run() {
            for (let i = 0; i < 1; i++) { for await (const n of numbers()) seen.push('for' + n); }
            for (const key in { a: 1 }) { for await (const n of numbers()) seen.push(key + n); }
            for (const item of ['of']) { for await (const n of numbers()) seen.push(item + n); }
            for await (const n of numbers()) for (let i = 0; i < 1; i++) seen.push('inner' + n);
        }
        run();
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        eval(&mut engine, source, tier);
        assert_eq!(
            eval(&mut engine, "seen.join()", tier),
            "for1,for2,a1,a2,of1,of2,inner1,inner2",
            "{tier:?}"
        );
    }
}

#[test]
fn for_await_still_needs_a_for_of_head() {
    for body in [
        "for await (let i = 0; i < 1; i++) {}",
        "for await (const key in {}) {}",
        "for (;;) { for await (const key in {}) {} }",
        "for await (let i = 0; i < 1; i++) { for await (const n of []) {} }",
        // The loop inside must not hide the `await` of this head.
        "for await (;;) { for (;;) break; }",
        r"for aw\u0061it (const n of []) {}",
        r"for (;;) { for aw\u0061it (const n of []) {} }",
    ] {
        let source = format!("async function f() {{ {body} }}");
        assert!(Engine::new().eval(&source, false).is_err(), "{body}");
    }
}

fn eval(engine: &mut Engine, source: &str, tier: Tier) -> String {
    match engine.eval(source, false).unwrap() {
        Completion::Value(value) => value,
        Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
    }
}
