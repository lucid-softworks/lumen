#![cfg(unix)]

use std::os::unix::process::ExitStatusExt;
use std::process::Command;

#[test]
fn sigint_runs_listeners_and_preserves_timers() {
    let result = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            r#"
            process.once("SIGINT", sig => console.log("once", sig));
            process.on("SIGINT", sig => console.log("native", sig));
            setTimeout(() => process.kill(process.pid, "SIGINT"), 5);
            setTimeout(() => console.log("bye"), 100);
        "#,
        ])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    assert_eq!(
        String::from_utf8(result.stdout).unwrap(),
        "once SIGINT\nnative SIGINT\nbye\n"
    );
}

#[test]
fn removing_final_listener_restores_termination() {
    let result = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            r#"
            const cb = () => {};
            process.on("SIGINT", cb);
            process.off("SIGINT", cb);
            process.kill(process.pid, 2);
        "#,
        ])
        .output()
        .unwrap();
    assert_eq!(result.status.signal(), Some(2), "{result:?}");
}
