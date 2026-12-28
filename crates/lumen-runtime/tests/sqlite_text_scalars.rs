#![cfg(unix)]

use lumen_host::Tier;
use lumen_runtime::Runtime;

#[test]
fn sqlite_text_scalar_boundaries_across_tiers() {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        Runtime::with_tier(Some(tier))
            .eval_module(
                include_str!("fixtures/sqlite_text_scalars.mjs"),
                "sqlite_text_scalars.mjs",
            )
            .unwrap_or_else(|error| panic!("SQLite text scalars in {tier:?}: {error:?}"));
    }
}
