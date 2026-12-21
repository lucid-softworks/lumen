use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn sync_generators_match_the_coroutine_protocol_in_every_tier() {
    check(
        include_str!("fixtures/vm-generators.js"),
        &[Tier::Interp, Tier::Bytecode, Tier::Jit],
    );
}

/// Only the compiled tiers: generators that stay on the coroutine fallback (the interpreter
/// tier, and bodies the bytecode compiler refuses) don't yet restore strictness across
/// resumes. That predates the VM path.
#[test]
fn vm_generators_keep_their_strictness_across_resumes() {
    check(
        include_str!("fixtures/vm-generators-strict.js"),
        &[Tier::Bytecode, Tier::Jit],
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
