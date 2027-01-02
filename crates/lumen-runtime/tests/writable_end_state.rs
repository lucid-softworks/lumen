//! `stream.Writable` end-state properties, write-after-end errors and `end()`
//! callback order. Each fixture also passes under Node.

use lumen_host::Tier;
use lumen_runtime::{Completion, Runtime};

fn run(name: &str, source: &str) {
    run_with_runtime(Runtime::new(), name, source);
}

fn run_with_runtime(mut runtime: Runtime, name: &str, source: &str) {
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
fn destroy_before_finish_cancels_only_work_that_has_not_started() {
    run_all_tiers(
        "destroy_before_finish.mjs",
        include_str!("fixtures/writable_end_state/destroy_before_finish.mjs"),
    );
}

#[test]
fn writable_closes_after_successful_completion() {
    run_all_tiers(
        "auto_destroy.mjs",
        include_str!("fixtures/writable_end_state/auto_destroy.mjs"),
    );
}

#[test]
fn corked_reentrant_writes_keep_submission_order() {
    run_all_tiers(
        "corked_reentrant_writes.mjs",
        include_str!("fixtures/writable_end_state/corked_reentrant_writes.mjs"),
    );
}

#[test]
fn duplex_readable_completion_is_independent_of_pipeline_finish() {
    run_all_tiers(
        "readable_completion.mjs",
        include_str!("fixtures/writable_end_state/readable_completion.mjs"),
    );
}

fn run_all_tiers(name: &str, source: &str) {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut runtime = Runtime::new();
        runtime.engine().set_tier(tier);
        runtime.engine().set_tier_threshold(0);
        run_with_runtime(runtime, name, source);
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
