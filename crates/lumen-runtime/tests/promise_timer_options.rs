use lumen_runtime::Runtime;

#[test]
fn promise_timer_options() {
    let source = r#"
        import timers from "node:timers/promises";
        const calls = [
            options => timers.setTimeout(1, 1, options),
            options => timers.setImmediate(1, options),
            options => timers.setInterval(1, 1, options).next(),
            options => timers.scheduler.wait(1, options),
        ];
        for (const call of calls) {
            for (const options of [null, [], 1, { ref: 0 }, { ref: null }, { signal: null }, { signal: {} }]) {
                const pending = call(options);
                let error;
                try { await pending; } catch (e) { error = e; }
                if (!(error instanceof TypeError) || error.code !== "ERR_INVALID_ARG_TYPE") {
                    throw Error("expected an invalid argument rejection");
                }
            }
        }
        if (await timers.setImmediate(42, { ref: true, signal: undefined }) !== 42) throw Error("valid options");
    "#;
    Runtime::new()
        .eval_module(source, "promise_timer_options.mjs")
        .unwrap();
}
