use lumen_runtime::Runtime;

#[test]
fn idle_tracing_channel() {
    let source = r#"
        import dc from "node:diagnostics_channel";
        const trace = dc.tracingChannel("idle-trace");
        const receiver = { base: 10 };
        function add(n) { return this.base + n; }
        const context = {};
        if (trace.traceSync(add, context, receiver, 2) !== 12) throw Error("wrong result");
        if ("result" in context) throw Error("idle trace wrote result");
        const promise = Promise.resolve(42);
        if (trace.tracePromise(() => promise, context) !== promise) throw Error("promise replaced");
        if (trace.tracePromise(add, context, receiver, 3) !== 13) throw Error("value wrapped");
        const failure = new Error("expected");
        for (const method of ["traceSync", "tracePromise"]) {
            let caught;
            try { trace[method](() => { throw failure; }, Object.freeze({})); } catch (e) { caught = e; }
            if (caught !== failure) throw Error("exception replaced");
        }
        let observed;
        const listener = ctx => { observed = ctx.result; };
        trace.end.subscribe(listener);
        trace.traceSync(add, context, receiver, 4);
        if (observed !== 14) throw Error("missing end event");
        trace.end.unsubscribe(listener);
        trace.traceSync(add, context, receiver, 5);
        if (context.result !== 14) throw Error("idle trace overwrote result");
    "#;
    Runtime::new()
        .eval_module(source, "idle_tracing_channel.mjs")
        .unwrap();
}
