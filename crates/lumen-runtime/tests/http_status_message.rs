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

#[test]
fn write_head_validates_the_status_before_changing_the_response() {
    Runtime::new()
        .eval_module(
            include_str!("fixtures/http_write_head.mjs"),
            "http_write_head.mjs",
        )
        .unwrap();
}

#[test]
fn responses_keep_a_status_above_599() {
    Runtime::new()
        .eval_module(
            include_str!("fixtures/http_status_range.mjs"),
            "http_status_range.mjs",
        )
        .unwrap();
}
