use lumen_runtime::Runtime;

#[test]
fn internationalized_hosts_file_urls_and_origins() {
    Runtime::new()
        .eval_module(include_str!("fixtures/url_parser.mjs"), "url_parser.mjs")
        .unwrap();
}
