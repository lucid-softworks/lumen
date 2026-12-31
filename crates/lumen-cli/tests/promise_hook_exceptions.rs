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

#[test]
fn async_exception_listeners_do_not_reenter_the_reporter() {
    for hook in ["onInit", "onSettled"] {
        let source = format!(
            r#"
            const {{ promiseHooks }} = require("node:v8");
            let count = 0;
            process.on("uncaughtException", async () => {{ count++; }});
            const stop = promiseHooks.{hook}(() => {{ throw Error("hook"); }});
            Promise.resolve(1);
            Promise.resolve(2);
            stop();
            console.log(count);
            "#
        );
        let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
            .args(["-e", &source])
            .output()
            .unwrap();
        assert!(output.status.success(), "{hook}: {output:?}");
        assert_eq!(output.stdout, b"2\n", "{hook}: {output:?}");
    }
}
