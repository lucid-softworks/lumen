use lumen_runtime::Runtime;

#[test]
fn http_write_and_end_match_node_chunk_encoding_and_destroyed_semantics() {
    Runtime::new()
        .eval_module(
            include_str!("fixtures/http_write_end_validation.mjs"),
            "http_write_end_validation.mjs",
        )
        .unwrap();
}
