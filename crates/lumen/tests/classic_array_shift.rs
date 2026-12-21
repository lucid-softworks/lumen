use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn push_built_array_shift_matches_the_spec_path_in_every_tier() {
    check(include_str!("fixtures/classic-array-shift.js"));
}

fn check(source: &str) {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        for threshold in [0, 8] {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(threshold);
            match engine.eval(source, false).unwrap() {
                Completion::Value(value) => assert_eq!(value, "passed", "{tier:?}, {threshold}"),
                Completion::Throw { name, message } => {
                    panic!("{tier:?}, {threshold}: {name}: {message}")
                }
            }
        }
    }
}
