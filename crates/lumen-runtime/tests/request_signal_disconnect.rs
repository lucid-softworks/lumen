use lumen_runtime::Runtime;

#[test]
fn served_request_signal_follows_the_client_connection() {
    Runtime::new()
        .eval_module(
            include_str!("fixtures/request_signal_disconnect.mjs"),
            "request_signal_disconnect.mjs",
        )
        .unwrap();
}
