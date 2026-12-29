use lumen::{bytecode::Tier, embed::Value, Engine};

#[test]
fn await_and_promise_resolve_fast_path_preserves_constructor_getters() {
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);

    let res = engine
        .eval_value(
            r#"
            let out = 0;
            (async () => {
                let s = 0;
                for (let i = 0; i < 10000; i++) s += await Promise.resolve(1);
                out = s;
            })();
            "#,
        )
        .unwrap()
        .ok()
        .expect("async start threw");
    let _ = res;
    engine.run_microtasks();
    let out = engine
        .eval_value("out")
        .unwrap()
        .ok()
        .expect("read out threw");
    assert!(matches!(out, Value::Num(n) if n == 10_000.0));

    // Own throwing constructor getter must still be observed by `await`.
    let mut e2 = Engine::new();
    e2.set_tier(Tier::Jit);
    e2.eval(
        r#"
        let caught = "";
        const p = Promise.resolve(1);
        Object.defineProperty(p, "constructor", { get() { throw new Error("own-ctor"); } });
        (async () => {
            try { await p; } catch (e) { caught = e.message; }
        })();
        "#,
        false,
    )
    .unwrap();
    e2.run_microtasks();
    let c = e2.eval_value("caught === 'own-ctor'").unwrap().ok().unwrap();
    assert!(matches!(c, Value::Bool(true)));

    // Promise.prototype.constructor getter must still be observed by Promise.resolve(p).
    let mut e3 = Engine::new();
    e3.set_tier(Tier::Jit);
    let ok = e3
        .eval_value(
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
        )
        .unwrap()
        .ok()
        .expect("proto-ctor test threw");
    assert!(matches!(ok, Value::Bool(true)));
}
