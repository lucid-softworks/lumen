#![cfg(unix)]

use std::{fs, process::Command};

#[test]
fn child_stdin_close() {
    let root = std::env::temp_dir().join(format!("lumen-child_stdin_close-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(
        root.join("main.cjs"),
        r#"
const { spawn } = require("node:child_process");
const child = spawn("sh", ["-c", "exec 0<&-; echo closed"]);
child.stdout.resume();
child.on("exit", () => console.log("exit"));
child.stdin.on("close", () => console.log("stdin"));
child.on("close", () => console.log("child"));
    "#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&root)
        .arg("main.cjs")
        .output()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        ["exit", "stdin", "child"]
    );
}
