use lumen::{bytecode::Tier, Completion, Engine};

fn eval_ok(engine: &mut Engine, src: &str) -> String {
    match engine.eval(src, false).unwrap() {
        Completion::Value(v) => v,
        Completion::Throw { name, message } => panic!("{name}: {message}"),
    }
}

#[test]
fn await_and_promise_resolve_fast_path_preserves_constructor_getters() {
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    eval_ok(
        &mut engine,
        r#"
        var out = 0;
        (async () => {
            let s = 0;
            for (let i = 0; i < 10000; i++) s += await Promise.resolve(1);
            out = s;
        })();
        "#,
    );
    assert_eq!(eval_ok(&mut engine, "out"), "10000");

    // Own throwing constructor getter must still be observed by `await`.
    let mut e2 = Engine::new();
    e2.set_tier(Tier::Jit);
    eval_ok(
        &mut e2,
        r#"
        var caught = "";
        const p = Promise.resolve(1);
        Object.defineProperty(p, "constructor", { get() { throw new Error("own-ctor"); } });
        (async () => {
            try { await p; } catch (e) { caught = e.message; }
        })();
        "#,
    );
    assert_eq!(eval_ok(&mut e2, "caught"), "own-ctor");

    // Promise.prototype.constructor getter must still be observed by Promise.resolve(p).
    let mut e3 = Engine::new();
    e3.set_tier(Tier::Jit);
    let ok = eval_ok(
        &mut e3,
        r#"
        const p = Promise.resolve(42);
        const same = Promise.resolve(p) === p;
        Object.defineProperty(Promise.prototype, "constructor", {
            get() { throw new Error("proto-ctor"); },
            configurable: true,
        });
        let saw = false;
        try { Promise.resolve(p); } catch (e) { saw = e.message === "proto-ctor"; }
        same && saw;
        "#,
    );
    assert_eq!(ok, "true");
}
