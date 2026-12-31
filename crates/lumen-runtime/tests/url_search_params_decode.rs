use lumen_host::Tier;
use lumen_runtime::Runtime;

#[test]
fn url_search_params_decode_malformed_escapes() {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        Runtime::with_tier(Some(tier))
            .eval_module(
                include_str!("fixtures/url_search_params_decode.mjs"),
                "url_search_params_decode.mjs",
            )
            .unwrap();
    }
}
