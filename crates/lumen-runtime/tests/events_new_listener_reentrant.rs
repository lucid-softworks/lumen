use lumen_runtime::Runtime;

#[test]
fn events_new_listener_reentrant() {
    Runtime::new()
        .eval_module(
            include_str!("fixtures/events_new_listener_reentrant.mjs"),
            "events_new_listener_reentrant.mjs",
        )
        .expect("listeners added after newListener must use the current listener table");
}
