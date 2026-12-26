use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn large_numbers_preserve_their_integer_part_in_nondecimal_radices() {
    let script = r#"
        [
            (2 ** 64).toString(16) === "10000000000000000",
            (1e21).toString(36) === "5v1j4f4ds79m9s",
            (-1e21).toString(36) === "-5v1j4f4ds79m9s",
            Number.MAX_VALUE.toString(2) === "1".repeat(53) + "0".repeat(971),
            (255.5).toString(16) === "ff.8",
            (2 ** 63).toString(16) === "8000000000000000"
        ].every(Boolean)
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(script, false).unwrap() {
            Completion::Value(value) => assert_eq!(value, "true", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}
