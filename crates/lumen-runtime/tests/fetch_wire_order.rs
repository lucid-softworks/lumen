use lumen_runtime::Runtime;

#[test]
fn fetch_preserves_wire_spelling_and_order() {
    Runtime::new()
        .eval_module(
            include_str!("fixtures/fetch_wire_order.mjs"),
            "fetch-wire-order.mjs",
        )
        .unwrap();
}
