use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn eval_skips_only_block_function_promotions_that_cross_lexicals() {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        let source = include_str!("fixtures/eval-annexb-lexicals.js");
        if let Completion::Throw { name, message } = engine.eval(source, false).expect("parse") {
            panic!("{tier:?}: {name}: {message}");
        }
    }
}
