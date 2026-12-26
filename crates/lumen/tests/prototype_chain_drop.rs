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

fn run_drop_script(source: &str) {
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

#[test]
fn long_closure_chain_drops_without_recursion() {
    run_drop_script(
        r#"
        let fnChain = null;
        for (let i = 0; i < 30000; i++) {
            const previous = fnChain;
            fnChain = () => previous;
        }
        fnChain = null;
        'passed'
    "#,
    );
}

#[test]
fn long_bound_chain_drops_without_recursion() {
    run_drop_script(
        r#"
        let boundChain = function () {};
        for (let i = 0; i < 10000; i++) {
            boundChain = boundChain.bind(null);
        }
        boundChain = null;
        'passed'
    "#,
    );
}

#[test]
fn long_proxy_target_chain_drops_without_recursion() {
    run_drop_script(
        r#"
        let proxyTarget = {};
        for (let i = 0; i < 30000; i++) {
            proxyTarget = new Proxy(proxyTarget, {});
        }
        proxyTarget = null;
        'passed'
    "#,
    );
}

#[test]
fn long_proxy_handler_chain_drops_without_recursion() {
    run_drop_script(
        r#"
        let proxyHandler = {};
        for (let i = 0; i < 30000; i++) {
            proxyHandler = new Proxy({}, proxyHandler);
        }
        proxyHandler = null;
        'passed'
    "#,
    );
}

#[test]
fn long_mixed_chain_drops_without_recursion() {
    run_drop_script(
        r#"
        let mixed = {};
        for (let i = 0; i < 10000; i++) {
            const step = i % 4;
            if (step === 0) {
                mixed = Object.create(mixed);
            } else if (step === 1) {
                const previous = mixed;
                mixed = () => previous;
            } else if (step === 2) {
                const target = typeof mixed === 'function' ? mixed : () => mixed;
                mixed = target.bind(null);
            } else {
                mixed = new Proxy(mixed, {});
            }
        }
        mixed = null;
        'passed'
    "#,
    );
}
