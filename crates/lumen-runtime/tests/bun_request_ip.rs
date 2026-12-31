use lumen_runtime::Runtime;

#[test]
fn bun_serve_exposes_the_live_request_peer() {
    Runtime::new()
        .eval_module(
            include_str!("fixtures/bun_request_ip.mjs"),
            "bun_request_ip.mjs",
        )
        .unwrap();
}
