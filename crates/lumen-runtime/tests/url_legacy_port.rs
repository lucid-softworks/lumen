use lumen_runtime::Runtime;

#[test]
fn legacy_url_parse_accepts_only_numeric_port_suffixes() {
    Runtime::new()
        .eval_module(
            include_str!("fixtures/url_legacy_port.mjs"),
            "url_legacy_port.mjs",
        )
        .unwrap();
}
