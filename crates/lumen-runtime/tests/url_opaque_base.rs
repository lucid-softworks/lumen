use lumen_runtime::Runtime;

#[test]
fn opaque_bases_only_resolve_fragment_references() {
    Runtime::new()
        .eval_module(
            include_str!("fixtures/url_opaque_base.mjs"),
            "url_opaque_base.mjs",
        )
        .unwrap();
}
