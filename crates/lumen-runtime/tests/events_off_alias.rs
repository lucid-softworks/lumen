use lumen_runtime::Runtime;

#[test]
fn events_off_alias() {
    Runtime::new()
        .eval_module(
            include_str!("fixtures/events_off_alias.mjs"),
            "events_off_alias.mjs",
        )
        .expect("off must alias removeListener even when a subclass overrides it");
}
