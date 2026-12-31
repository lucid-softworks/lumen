use std::process::Command;

#[test]
fn hook_changes_inside_promise_reactions_and_await_continuations() {
    let source = include_str!("fixtures/async_hook_registration.cjs");
    let run = |executable: &str, flags: &[&str]| {
        let output = Command::new(executable)
            .args(flags)
            .args(["-e", source])
            .output()
            .expect("run promise hook registration fixture");
        assert!(
            output.status.success(),
            "{executable} {flags:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "restored");
    };
    if Command::new("node").arg("-v").output().is_ok() {
        run("node", &[]);
    }
    for tier in ["interp", "bytecode", "jit"] {
        run(
            env!("CARGO_BIN_EXE_lumen-cli"),
            &[&format!("--tier={tier}")],
        );
    }
}
