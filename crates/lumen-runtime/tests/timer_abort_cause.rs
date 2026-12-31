use lumen_runtime::Runtime;

#[test]
fn timer_abort_cause() {
    let source = r#"
        import timers from "node:timers/promises";
        async function check(pending, reason) {
            let error;
            try { await pending; } catch (e) { error = e; }
            if (!(error instanceof Error) || error.name !== "AbortError" || error.code !== "ABORT_ERR") {
                throw Error("expected a coded AbortError");
            }
            if (error.cause !== reason) throw Error("lost abort reason");
        }
        const reason = new Error("cancelled by caller");
        const before = new AbortController();
        before.abort(reason);
        const options = { signal: before.signal };
        await check(timers.setTimeout(10, 1, options), reason);
        await check(timers.setImmediate(1, options), reason);
        await check(timers.setInterval(10, 1, options).next(), reason);
        await check(timers.scheduler.wait(10, options), reason);
        const during = new AbortController();
        const pending = timers.setTimeout(100, 1, { signal: during.signal });
        during.abort("stop");
        await check(pending, "stop");
        const immediate = new AbortController();
        const next = timers.setImmediate(1, { signal: immediate.signal });
        immediate.abort(0);
        await check(next, 0);
    "#;
    Runtime::new()
        .eval_module(source, "timer_abort_cause.mjs")
        .unwrap();
}
