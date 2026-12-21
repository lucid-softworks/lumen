use lumen_runtime::Runtime;

#[test]
fn request_credentials_survive_copy_and_clone() {
    Runtime::new()
        .eval_module(
            include_str!("fixtures/request_credentials.mjs"),
            "request_credentials.mjs",
        )
        .unwrap();
}
