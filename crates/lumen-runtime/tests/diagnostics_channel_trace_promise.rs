use lumen_runtime::Runtime;

#[test]
fn trace_promise_events_follow_settlement() {
    Runtime::new()
        .eval_module(
            include_str!("fixtures/diagnostics_channel_trace_promise.mjs"),
            "diagnostics-channel-trace-promise.mjs",
        )
        .expect("tracePromise() must publish async events with the settled promise's outcome");
}
