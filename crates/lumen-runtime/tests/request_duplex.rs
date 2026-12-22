use lumen_runtime::Runtime;

#[test]
fn request_exposes_read_only_half_duplex() {
    Runtime::new()
        .eval_module(
            include_str!("fixtures/request_duplex.mjs"),
            "request_duplex.mjs",
        )
        .unwrap();
}
