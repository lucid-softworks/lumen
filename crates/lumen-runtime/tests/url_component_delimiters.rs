use lumen_runtime::Runtime;

#[test]
fn serialized_delimiters_and_public_url_components() {
    Runtime::new()
        .eval_module(
            include_str!("fixtures/url_component_delimiters.mjs"),
            "url_component_delimiters.mjs",
        )
        .unwrap();
}
