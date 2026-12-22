use lumen_runtime::Runtime;

#[test]
fn server_response_exposes_the_effective_reason_phrase() {
    Runtime::new()
        .eval_module(
            include_str!("fixtures/http_status_message.mjs"),
            "http_status_message.mjs",
        )
        .unwrap();
}
