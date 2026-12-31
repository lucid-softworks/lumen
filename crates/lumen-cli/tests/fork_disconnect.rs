use std::{fs, process::Command};

#[test]
fn fork_drains_messages_and_disconnects_once_before_close() {
    let path =
        std::env::temp_dir().join(format!("lumen-fork-disconnect-{}.cjs", std::process::id()));
    fs::write(
        &path,
        r#"
        if (process.argv[2] === "child") {
            console.log("unconsumed stdout");
            process.send("last");
            process.exit(0);
        } else {
            const {fork} = require("node:child_process");
            for (let i = 0; i < 6; ++i) {
                const child = fork(__filename, ["child"], {silent:true});
                const log = [];
                child.on("message", value => {
                    log.push(value);
                    if (i % 2) child.disconnect();
                });
                child.on("disconnect", () => log.push("disconnect", child.connected));
                child.on("close", code => console.log(log.join(","), code));
            }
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
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "last,disconnect,false 0\n".repeat(6)
    );
}
