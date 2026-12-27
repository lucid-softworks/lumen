use lumen::{bytecode::Tier, Completion, Engine};

fn check_tiers(source: &str, result: &str) {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        assert!(matches!(
            engine
                .eval(include_str!("fixtures/builtin_internal_slots.js"), false)
                .expect("load slot regressions"),
            Completion::Value(_)
        ));
        if !source.is_empty() {
            assert!(matches!(
                engine.eval(source, false).expect("start async regression"),
                Completion::Value(_)
            ));
        }
        match engine
            .eval(result, false)
            .expect("evaluate slot regression")
        {
            Completion::Value(value) => assert_eq!(value, "ok", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}

#[test]
fn buffer_metadata_and_dataview_backing_are_internal() {
    check_tiers("", "testBufferSlots()");
}

#[test]
fn disposable_stack_state_is_internal() {
    check_tiers(
        "let result = 'pending'; testDisposableSlots().then(value => result = value, error => result = String(error));",
        "result",
    );
}

#[cfg(feature = "intl")]
#[test]
fn intl_state_is_internal() {
    check_tiers("", "testIntlSlots()");
}
