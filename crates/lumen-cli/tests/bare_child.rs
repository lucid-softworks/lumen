use std::process::Command;

#[test]
fn bare_child() {
    let path = std::env::temp_dir().join(format!("bare_child-{}.cjs", std::process::id()));
    std::fs::write(
        &path,
        r#"
const {ChildProcess} = require("node:child_process");
const child = new ChildProcess();
for (const event of ["spawn", "exit", "close", "error"]) {
  child.on(event, () => console.log("unexpected", event));
}
if (child.connected !== false || child.pid !== undefined) throw Error("spawned");
for (const name of ["stdin", "stdout", "stderr", "stdio"]) {
  if (child[name] !== undefined) throw Error(name);
  child[name] = 42;
  if (child[name] !== 42) throw Error("assignment");
}
child.ref();
child.unref();
if (child.kill() || child.killed) throw Error("kill");
console.log("ok");
"#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .arg(&path)
        .output()
        .unwrap();
    std::fs::remove_file(path).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), "ok");
}
