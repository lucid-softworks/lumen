//! Build-time parsed scripts. Indexes only apply to the exact embedded bytes.
use lumen_host::{EmbeddedIndex, Engine};

type Script = (&'static [u8], EmbeddedIndex);

macro_rules! script {
    ($name:literal) => {
        (
            include_bytes!(concat!(env!("OUT_DIR"), "/", $name, ".snap")),
            include!(concat!(env!("OUT_DIR"), "/", $name, ".index.rs")),
        )
    };
}

pub(super) const PROCESS: Script = script!("process");
pub(super) const WORKER: Script = script!("worker");
pub(super) const DENO_READS: Script = script!("deno_reads");
pub(super) const ERROR_REPORTING: Script = script!("error_reporting");

pub(super) const EXTENSIONS: &[Script] = &[
    PROCESS,
    WORKER,
    lumen_web::GLUE_INDEX,
    lumen_node::GLUE_INDEX,
];

pub(super) fn run(engine: &mut Engine, (bytes, index): Script, source: &str) {
    engine
        .eval_embedded_snapshot(bytes, index, false)
        .or_else(|_| engine.eval(source, false))
        .expect("validated runtime bootstrap parses");
}
