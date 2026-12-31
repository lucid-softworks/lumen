use lumen_runtime::Runtime;

#[test]
fn stringify_ignores_unsupported_values() {
    Runtime::new()
        .eval_module(
            include_str!("fixtures/querystring_stringify.mjs"),
            "querystring_stringify.mjs",
        )
        .expect("querystring stringify should match Node.js");
}
