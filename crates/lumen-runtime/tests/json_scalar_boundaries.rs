#![cfg(unix)]

use lumen_host::Tier;
use lumen_runtime::Runtime;

#[test]
fn json_escaped_scalar_boundaries_across_tiers() {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        Runtime::with_tier(Some(tier))
            .eval_module(
                include_str!("fixtures/json_scalar_boundaries.mjs"),
                "json_scalar_boundaries.mjs",
            )
            .unwrap_or_else(|error| panic!("JSON scalars in {tier:?}: {error:?}"));
    }
}
