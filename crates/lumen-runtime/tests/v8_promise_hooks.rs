use lumen_runtime::Runtime;
use std::process::Command;

fn check_registration(api: &str) {
    let source = format!(
        "{}\nawait checkRegistration({api:?});",
        include_str!("fixtures/v8_promise_hooks.mjs"),
    );
    let reference = Command::new("node")
        .args(["--input-type=module", "-e", &source])
        .output()
        .expect("Node.js is required for promise hook differential tests");

    assert!(
        reference.status.success(),
        "Node.js {api}: {}",
        String::from_utf8_lossy(&reference.stderr)
    );

    Runtime::new()
        .eval_module(&source, "v8_promise_hooks.mjs")
        .unwrap();
}

#[test]
fn create_hook_tracks_promise_lifecycle_and_disposal() {
    check_registration("createHook");
}

#[test]
fn on_init_tracks_promise_identity_parents_and_disposal() {
    check_registration("onInit");
}

#[test]
fn on_before_tracks_promise_identity_and_disposal() {
    check_registration("onBefore");
}

#[test]
fn on_after_tracks_promise_identity_and_disposal() {
    check_registration("onAfter");
}

#[test]
fn on_settled_tracks_promise_identity_and_disposal() {
    check_registration("onSettled");
}
