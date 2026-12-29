use lumen_runtime::Runtime;

#[test]
fn outgoing_http_messages_validate_chunks_falsy_end_and_destroyed_streams() {
    Runtime::new()
        .eval_module(
            include_str!("fixtures/http_write_end_parity.mjs"),
            "http_write_end_parity.mjs",
        )
        .unwrap();
}
