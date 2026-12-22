use std::process::Command;

#[test]
fn child_stdin_encoding() {
    let result = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args(["-e", r#"
            const {spawn} = require("node:child_process");
            const child = spawn(process.execPath, ["-e", "process.stdin.on('data', b => console.log(b.toString()))"]);
            for (const pipe of [child.stdout, child.stderr, child.stdin]) {
              if (pipe.setEncoding("utf8") !== pipe) throw Error("not chainable");
            }
            child.stdout.on("data", text => console.log(text.trim()));
            child.stdin.setEncoding("hex");
            child.stdin.end("hello");
        "#]).output().unwrap();
    assert!(result.status.success(), "{result:?}");
    assert_eq!(String::from_utf8(result.stdout).unwrap().trim(), "hello");
}
