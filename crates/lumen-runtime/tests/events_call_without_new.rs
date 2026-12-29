use lumen_runtime::Runtime;

#[test]
fn events_call_without_new() {
    Runtime::new()
        .eval_module(
            include_str!("fixtures/events_call_without_new.mjs"),
            "events_call_without_new.mjs",
        )
        .expect("EventEmitter must accept an existing instance, as util.inherits code expects");
}
