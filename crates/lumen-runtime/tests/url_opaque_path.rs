use lumen_runtime::Runtime;

#[test]
fn opaque_url_spaces_survive_query_and_fragment_removal() {
    Runtime::new()
        .eval_module(
            include_str!("fixtures/url_opaque_path.mjs"),
            "url_opaque_path.mjs",
        )
        .unwrap();
}
