use std::process::Command;

#[test]
fn reports_hook_errors_after_the_subscribers_and_before_continuing_the_operation() {
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/promise_hook_exceptions.cjs"
    );
    let notifications = "hook:one,hook:two,monitor:one,caught:one,monitor:two,caught:two";

    for (hook, before, after, mode) in [
        (
            "onInit",
            "before resolve",
            "after resolve,microtask,reaction:42,reaction microtask",
            "",
        ),
        (
            "onBefore",
            "before resolve,after resolve,microtask",
            "reaction:42,reaction microtask",
            "",
        ),
        (
            "onAfter",
            "before resolve,after resolve,microtask,reaction:42",
            "reaction microtask",
            "",
        ),
        (
            "onSettled",
            "before resolve",
            "after resolve,microtask,reaction:42,reaction microtask",
            "",
        ),
        (
            "onInit",
            "before resolve",
            "after resolve,microtask,reaction:42,reaction microtask",
            "poison-push",
        ),
    ] {
        let expected = format!("{before},{notifications},{after}\n");
        for tier in ["interp", "bytecode", "jit"] {
            let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
                .args([
                    &format!("--tier={tier}"),
                    "--tier-threshold=0",
                    fixture,
                    hook,
                    mode,
                ])
                .output()
                .expect("run promise hook fixture");
            assert!(
                output.status.success() && output.stderr.is_empty(),
                "{hook} ({mode}) on {tier}: {output:?}"
            );
            assert_eq!(output.stdout, expected.as_bytes(), "{hook} ({mode}) on {tier}");
        }
    }
}
