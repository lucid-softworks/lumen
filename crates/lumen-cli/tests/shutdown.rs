use std::process::Command;

#[test]
fn normal_exit_finishes_pending_work_and_flushes_partial_output() {
    let dir = std::env::temp_dir().join(format!("lumen-shutdown-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("entry.cjs");
    std::fs::write(
        &script,
        r#"
          const fs = require("node:fs/promises");
          process.stderr.write("pending");
          setTimeout(() => {
            fs.writeFile(__dirname + "/result.txt", "finished").then(() => {
              process.stdout.write("x".repeat(1024 * 1024));
            });
          }, 1);
        "#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .arg(&script)
        .output()
        .expect("run shutdown fixture");
    let written = std::fs::read_to_string(dir.join("result.txt"));
    let _ = std::fs::remove_dir_all(&dir);

    assert!(output.status.success(), "{:?}", output);
    assert_eq!(written.unwrap(), "finished");
    assert_eq!(output.stdout.len(), 1024 * 1024);
    assert!(output.stdout.iter().all(|byte| *byte == b'x'));
    assert_eq!(output.stderr, b"pending");
}

#[test]
fn natural_exit_uses_the_final_status_without_restarting_the_loop() {
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            r#"
            const p = process;
            p.on("exit", (code) => {
                console.log("exit", code);
                p.exitCode = 43;
                setTimeout(() => console.log("late"), 0);
            });
            setTimeout(() => { p.exitCode = 42; console.log("drained"); }, 0);
            globalThis.process = {};
        "#,
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(43), "{output:?}");
    assert_eq!(output.stdout, b"drained\nexit 42\n");
}

#[test]
fn natural_exit_defaults_to_zero() {
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args(["-e", "process.once('exit', code => console.log(code));"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"0\n");
}

#[test]
fn natural_exit_fires_before_exit_before_exit() {
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            r#"
            process.on("beforeExit", code => console.log("beforeExit", code));
            process.on("exit", code => console.log("exit", code));
            require("node:test").test("sample", () => console.log("ran"));
        "#,
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"ran\nbeforeExit 0\nexit 0\n");
}

#[test]
fn before_exit_can_schedule_async_work_and_update_exit_code() {
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            r#"
            let round = 0;
            process.on("beforeExit", code => {
                console.log("beforeExit", round, code);
                if (round === 0) {
                    round++;
                    setTimeout(() => {
                        console.log("timer");
                        process.exitCode = 7;
                    }, 5);
                } else if (round === 1) {
                    round++;
                    setImmediate(() => console.log("immediate"));
                }
            });
            process.on("exit", code => console.log("exit", code));
        "#,
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(7), "{output:?}");
    assert_eq!(
        output.stdout,
        b"beforeExit 0 0\ntimer\nbeforeExit 1 7\nimmediate\nbeforeExit 2 7\nexit 7\n"
    );
}

#[test]
fn before_exit_microtasks_and_next_tick_drain_without_extra_before_exit() {
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            r#"
            let count = 0;
            process.on("beforeExit", code => {
                count++;
                console.log("beforeExit", count, code);
                Promise.resolve().then(() => console.log("microtask"));
                process.nextTick(() => console.log("nextTick"));
            });
            process.on("exit", code => console.log("exit", code));
        "#,
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        output.stdout,
        b"beforeExit 1 0\nmicrotask\nnextTick\nexit 0\n"
    );
}

#[test]
fn before_exit_is_skipped_after_fatal_rejection_and_handles_thrown_errors() {
    let fatal = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            r#"
            process.on("beforeExit", () => console.log("unexpected beforeExit"));
            process.on("exit", code => console.log("exit", code));
            Promise.reject(new Error("fatal"));
        "#,
        ])
        .output()
        .unwrap();
    assert_eq!(fatal.status.code(), Some(1), "{fatal:?}");
    assert_eq!(fatal.stdout, b"exit 1\n");

    let thrown = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            r#"
            process.on("beforeExit", () => {
                console.log("beforeExit");
                throw new Error("boom");
            });
            process.on("exit", code => console.log("exit", code));
        "#,
        ])
        .output()
        .unwrap();
    assert_eq!(thrown.status.code(), Some(1), "{thrown:?}");
    assert_eq!(thrown.stdout, b"beforeExit\nexit 1\n");
    assert!(String::from_utf8_lossy(&thrown.stderr).contains("boom"));
}
