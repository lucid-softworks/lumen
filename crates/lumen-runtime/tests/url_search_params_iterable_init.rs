use lumen_runtime::Runtime;

#[test]
fn url_search_params_iterable_init() {
    Runtime::new()
        .eval_module(
            include_str!("fixtures/url_search_params_iterable_init.mjs"),
            "url_search_params_iterable_init.mjs",
        )
        .expect("URLSearchParams must accept iterable pairs and reject invalid tuples");
}
