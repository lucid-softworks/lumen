//! `stream.Writable` end-state properties, write-after-end errors and `end()`
//! callback order. Each fixture also passes under Node.

use lumen_runtime::{Completion, Runtime};

fn run(name: &str, source: &str) {
    let mut runtime = Runtime::new();
    runtime
        .eval_module(source, name)
        .unwrap_or_else(|error| panic!("{name}: {error:?}"));
    let check = r#"if (globalThis.passed !== true) throw new Error("fixture did not finish")"#;
    if let Completion::Throw {
        name: kind,
        message,
    } = runtime.eval(check).unwrap()
    {
        panic!("{name}: {kind}: {message}");
    }
}

#[test]
fn writable_exposes_end_state_properties() {
    run(
        "state.mjs",
        include_str!("fixtures/writable_end_state/state.mjs"),
    );
}

#[test]
fn repeated_end_callbacks_run_before_finish() {
    run(
        "repeated_end.mjs",
        include_str!("fixtures/writable_end_state/repeated_end.mjs"),
    );
}

#[test]
fn write_after_end_reports_the_node_error() {
    run(
        "write_after_end.mjs",
        include_str!("fixtures/writable_end_state/write_after_end.mjs"),
    );
}

#[test]
fn failed_or_destroyed_streams_settle_every_end_callback() {
    run(
        "failures.mjs",
        include_str!("fixtures/writable_end_state/failures.mjs"),
    );
}

#[test]
fn writable_rejects_invalid_chunks_before_queue_admission() {
    run(
        "chunk_validation.mjs",
        include_str!("fixtures/writable_end_state/chunk_validation.mjs"),
    );
}
