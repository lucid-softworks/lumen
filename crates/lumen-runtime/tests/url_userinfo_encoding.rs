//! URL credentials use the WHATWG userinfo percent-encode set.

use lumen_runtime::Runtime;

#[test]
fn userinfo_encoding_preserves_component_boundaries() {
    Runtime::new()
        .eval_module(
            include_str!("fixtures/url_userinfo_encoding.mjs"),
            "url_userinfo_encoding.mjs",
        )
        .unwrap();
}
