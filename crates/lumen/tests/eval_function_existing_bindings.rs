use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn eval_function_declarations_preserve_existing_binding_attributes() {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        let source = include_str!("fixtures/eval-function-existing-bindings.js");
        if let Completion::Throw { name, message } = engine.eval(source, false).expect("parse") {
            panic!("{tier:?}: {name}: {message}");
        }
    }
}
