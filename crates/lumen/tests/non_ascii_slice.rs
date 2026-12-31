use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn non_ascii_slices_match_code_unit_semantics_in_every_tier() {
    check(
        include_str!("fixtures/non-ascii-slice.js"),
        &[Tier::Interp, Tier::Bytecode, Tier::Jit],
    );
}

fn check(source: &str, tiers: &[Tier]) {
    for &tier in tiers {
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
