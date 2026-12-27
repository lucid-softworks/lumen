use lumen_runtime::Runtime;

#[test]
fn fetch_honors_redirect_mode_on_real_http_connections() {
    Runtime::new()
        .eval_module(
            include_str!("fixtures/fetch_redirect_mode.mjs"),
            "fetch-redirect-mode.mjs",
        )
        .unwrap();
}
