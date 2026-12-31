use lumen_runtime::Runtime;

#[test]
fn unescape_preserves_plus_and_decodes_valid_escapes() {
    Runtime::new()
        .eval_module(
            include_str!("fixtures/querystring_unescape.mjs"),
            "querystring_unescape.mjs",
        )
        .expect("querystring unescape should match Node.js");
}
