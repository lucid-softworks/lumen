use lumen_runtime::Runtime;

#[test]
fn stream_constructors_accept_an_existing_instance() {
    Runtime::new()
        .eval_module(
            include_str!("fixtures/stream_call_without_new.mjs"),
            "stream_call_without_new.mjs",
        )
        .expect("stream constructors must work with Base.call(this) and util.inherits");
}

#[test]
fn net_constructors_accept_an_existing_instance() {
    Runtime::new()
        .eval_module(
            include_str!("fixtures/net_call_without_new.mjs"),
            "net_call_without_new.mjs",
        )
        .expect("net constructors must work with Base.call(this) and util.inherits");
}

#[test]
fn http_constructors_accept_an_existing_instance() {
    Runtime::new()
        .eval_module(
            include_str!("fixtures/http_call_without_new.mjs"),
            "http_call_without_new.mjs",
        )
        .expect("http constructors must work with Base.call(this) and util.inherits");
}
