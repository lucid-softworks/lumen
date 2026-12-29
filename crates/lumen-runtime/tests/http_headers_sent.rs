use lumen_runtime::Runtime;

#[test]
fn server_response_rejects_header_writes_after_the_head_is_sent() {
    Runtime::new()
        .eval_module(
            include_str!("fixtures/http_headers_sent.mjs"),
            "http_headers_sent.mjs",
        )
        .unwrap();
}
