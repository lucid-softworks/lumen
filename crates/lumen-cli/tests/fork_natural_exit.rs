use std::{fs, process::Command};

#[test]
fn send_only_fork_exits_after_final_message() {
    let path = std::env::temp_dir().join(format!("lumen-fork-natural-{}.cjs", std::process::id()));
    fs::write(
        &path,
        r#"
        if (process.argv[2] === "child") {
            process.send(process.connected ? "hello" : "disconnected");
        } else {
            const child = require("node:child_process").fork(__filename, ["child"]);
            const guard = setTimeout(() => { console.log("stalled"); child.kill(); }, 5000);
            child.on("message", value => console.log(value));
            child.on("disconnect", () => console.log("disconnect"));
            child.on("close", code => { clearTimeout(guard); console.log("close", code); });
        }
    "#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .arg(&path)
        .output()
        .unwrap();
    fs::remove_file(path).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"hello\ndisconnect\nclose 0\n");
}
