use lumen_runtime::Runtime;

#[test]
fn fetch_sends_request_headers_matching_the_request_mode() {
    Runtime::new()
        .eval_module(
            include_str!("fixtures/fetch_request_headers.mjs"),
            "fetch-request-headers.mjs",
        )
        .unwrap();
}
