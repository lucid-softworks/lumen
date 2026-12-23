use lumen_runtime::Runtime;

#[test]
fn url_search_params_primitive_init() {
    Runtime::new()
        .eval_module(
            include_str!("fixtures/url_search_params_primitive_init.mjs"),
            "url_search_params_primitive_init.mjs",
        )
        .unwrap();
}
