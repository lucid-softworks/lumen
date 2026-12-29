use lumen_host::Tier;
use lumen_runtime::Runtime;

#[test]
fn client_request_destination_is_selected_at_construction() {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        Runtime::with_tier(Some(tier))
            .eval_module(
                include_str!("fixtures/http_request_destination.mjs"),
                "http_request_destination.mjs",
            )
            .unwrap_or_else(|error| panic!("HTTP request destination in {tier:?}: {error:?}"));
    }
}
