#[cfg(unix)]
use std::fs;
use std::process::Command;

#[cfg(unix)]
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

#[test]
fn destroying_ending_child_stdin_delivers_eof_without_finish() {
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/child_stdin_destroy.cjs"
    );
    for tier in ["interp", "bytecode", "jit"] {
        let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
            .args([&format!("--tier={tier}"), "--tier-threshold=0", fixture])
            .output()
            .unwrap();
        assert!(output.status.success(), "{tier}: {output:?}");
    }
}
