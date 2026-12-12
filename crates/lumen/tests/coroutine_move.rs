use lumen::{Completion, Engine};

#[test]
fn moving_an_engine_preserves_suspended_generator_state() {
    let mut engine = Engine::new();
    let first = engine.eval(
        "var calls = 0; function* gen() { const x = yield ++calls; return x + ++calls; }
         var it = gen(); it.next().value",
        false,
    );
    assert!(matches!(first, Ok(Completion::Value(s)) if s == "1"));

    // Swap two live engines so this cannot be optimized into an in-place move.
    let mut other = Engine::new();
    std::mem::swap(&mut engine, &mut other);
    let resumed = other.eval("it.next(40).value", false);
    assert!(matches!(resumed, Ok(Completion::Value(s)) if s == "42"));
    assert!(
        matches!(engine.eval("typeof calls", false), Ok(Completion::Value(s)) if s == "undefined")
    );
}
