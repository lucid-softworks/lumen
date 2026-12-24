use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn values_iterator_reads_current_typed_array_elements_from_the_prototype() {
    let source = r#"
        const view = new Uint8Array(1);
        const source = { length: 2 };
        Object.setPrototypeOf(source, view);
        const values = Array.prototype.values.call(source);

        view[0] = 42;
        const first = values.next();
        const second = values.next();
        !first.done && first.value === 42 &&
            !second.done && second.value === undefined && values.next().done;
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(source, false).expect("parse") {
            Completion::Value(value) => assert_eq!(value, "true", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}
