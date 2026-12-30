//! `http.ServerResponse#assignSocket` and `#detachSocket`.
use lumen_runtime::Runtime;

const PRELUDE: &str = include_str!("fixtures/http_response_socket/prelude.mjs");
fn run(body: &str, name: &str) {
    Runtime::new()
        .eval_module(&format!("{PRELUDE}{body}"), name)
        .unwrap();
}

#[test]
fn headers() {
    run(
        include_str!("fixtures/http_response_socket/headers.mjs"),
        "headers.mjs",
    );
}
#[test]
fn socket() {
    run(
        include_str!("fixtures/http_response_socket/socket.mjs"),
        "socket.mjs",
    );
}
