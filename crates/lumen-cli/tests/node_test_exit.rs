use std::process::Command;

#[test]
fn failed_tests_set_exit_status_even_if_the_promise_is_handled() {
    for (script, status) in [
        (r#"test("sync", () => { throw Error("failed") })"#, 1),
        (
            r#"test("caught", () => { throw Error("failed") }).catch(() => {})"#,
            1,
        ),
        (
            r#"test("async", async () => { await 0; throw Error("failed") }).catch(() => {})"#,
            1,
        ),
        (
            r#"process.exitCode = 7; test("custom", () => Promise.reject(Error("failed")))"#,
            7,
        ),
        (r#"test("pass", async () => {})"#, 0),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
            .args([
                "-e",
                &format!("const {{test}} = require('node:test'); {script}"),
            ])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(status), "{output:?}");
    }
}
