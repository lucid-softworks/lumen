use lumen_runtime::Runtime;

#[test]
fn http_server_shutdown_drains_and_releases_connections() {
    Runtime::new()
        .eval_module(
            include_str!("fixtures/http_server_shutdown.mjs"),
            "http_server_shutdown.mjs",
        )
        .unwrap();
}
