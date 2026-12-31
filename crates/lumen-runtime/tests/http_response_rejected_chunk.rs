use lumen_runtime::Runtime;

#[test]
fn server_response_rejected_chunk_leaves_the_head_open() {
    Runtime::new()
        .eval_module(
            include_str!("fixtures/http_response_rejected_chunk.mjs"),
            "http_response_rejected_chunk.mjs",
        )
        .unwrap();
}
