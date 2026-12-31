//! DataView numeric and BigInt reads preserve endianness, bounds and backing memory.
use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn dataview_reads_and_writes_preserve_bytes() {
    let source = include_str!("fixtures/dataview_endian.js");
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(source, false).unwrap() {
            Completion::Value(value) => assert_eq!(value, "passed", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}
