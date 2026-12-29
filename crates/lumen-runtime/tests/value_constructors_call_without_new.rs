use lumen_runtime::Runtime;

#[test]
fn value_constructors_handle_calls_and_subclasses() {
    Runtime::new()
        .eval_module(
            include_str!("fixtures/value_constructors_call_without_new.mjs"),
            "value_constructors_call_without_new.mjs",
        )
        .expect("callable value constructors must preserve receiver and subclass semantics");
}
