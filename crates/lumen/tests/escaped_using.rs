use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn using_declarations_require_literal_keywords() {
    // Try all tiers before asserting to make failures visible in each engine configuration.
    let mut failures = Vec::new();
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        for source in [
            r"{ \u0075sing x = null; }",
            r"async function f() { a\u0077ait using x = null; }",
            r"async function f() { await \u0075sing x = null; }",
            r"for (\u0075sing x = null; false;) {}",
            r"for (\u0075sing x of []) {}",
            r"async function f() { for (a\u0077ait using x of []) {} }",
            r"async function f() { for (await \u0075sing x of []) {} }",
        ] {
            if engine.eval(source, false).is_ok() {
                failures.push((tier, source));
            }
        }
        let controls = r"
            let n = 0;
            { using \u0078 = null; n++; }
            { let \u0075sing = 0; for (\u0075sing of [1, 2]) n += using; }
            async function valid() { await using x = null; }
            n;
        ";
        match engine.eval(controls, false).unwrap() {
            Completion::Value(v) => assert_eq!(v, "4"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
}
