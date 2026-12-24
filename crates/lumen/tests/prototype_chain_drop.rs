use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn a_long_prototype_chain_drops_without_recursion() {
    let source = r#"
        function build() {
            let object = {};
            for (let i = 0; i < 30000; i++) object = Object.create(object);
            return object;
        }
        let object = build();
        object = null;

        // Each link also holds the next one in a property.
        let linked = {};
        for (let i = 0; i < 30000; i++) linked = { __proto__: linked, parent: linked };
        linked = null;

        // Each link is a promise that holds another object.
        function Link() {}
        const settle = resolve => resolve({});
        for (let i = 0; i < 30000; i++) Link.prototype = Reflect.construct(Promise, [settle], Link);
        let holder = Promise.resolve({ head: Link.prototype });
        Link.prototype = null;
        holder = null;
        'passed'
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(source, false).unwrap() {
            Completion::Value(value) => assert_eq!(value, "passed", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}
