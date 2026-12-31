use lumen_runtime::Runtime;

#[test]
fn trace_callback_position() {
    let source = r#"
        import dc from "node:diagnostics_channel";
        const trace = dc.tracingChannel("callback-position");
        const log = [];
        for (const key of ["start", "asyncStart", "asyncEnd", "end"]) {
            trace[key].subscribe(ctx => log.push(key === "asyncStart" ? key + ctx.result : key));
        }
        for (const position of [undefined, -1, -2, 0, 1]) {
            const ctx = {};
            const receiver = {};
            function callback(err, value) {
                if (this !== receiver || err !== null || value !== 42) throw Error("callback arguments");
                log.push("called");
                return 7;
            }
            const args = position === -2 || position === 0 ? [callback, 1] : [1, callback];
            const result = trace.traceCallback((a, b) => {
                const cb = typeof a === "function" ? a : b;
                if (cb.call(receiver, null, 42) !== undefined) throw Error("wrapped callback return");
                return 9;
            }, position, ctx, null, ...args);
            if (result !== 9 || log.join(",") !== "start,asyncStart42,called,asyncEnd,end") throw Error(log.join(","));
            log.length = 0;
        }
        for (const position of [-2, 0, 1]) {
            let error;
            try { trace.traceCallback(() => log.push("ran"), position, {}, null, 42); } catch (e) { error = e; }
            if (!(error instanceof TypeError) || error.code !== "ERR_INVALID_ARG_TYPE" || log.length) throw Error("invalid slot");
        }
        const idle = dc.tracingChannel("idle-callback");
        const fn = () => 3;
        if (idle.traceCallback(cb => cb, 0, {}, null, fn) !== fn) throw Error("wrapped without subscribers");
    "#;
    Runtime::new()
        .eval_module(source, "trace_callback_position.mjs")
        .unwrap();
}
