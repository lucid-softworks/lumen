use lumen_runtime::Runtime;

#[test]
fn opaque_paths_encode_controls_and_preserve_spaces() {
    Runtime::new()
        .eval_module(
            include_str!("fixtures/url_opaque_path.mjs"),
            "url_opaque_path.mjs",
        )
        .unwrap();
}
