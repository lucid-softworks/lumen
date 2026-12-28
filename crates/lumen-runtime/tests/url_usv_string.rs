use lumen_host::Tier;
use lumen_runtime::Runtime;

#[test]
fn url_web_idl_scalar_strings_across_tiers() {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        Runtime::with_tier(Some(tier))
            .eval_module(
                include_str!("fixtures/url_usv_string.mjs"),
                "url_usv_string.mjs",
            )
            .unwrap_or_else(|error| panic!("URL USVString in {tier:?}: {error:?}"));
    }
}
