use std::process::Command;

#[cfg(unix)]
#[test]
fn spawn_path() {
    let path = std::env::temp_dir().join(format!("spawn_path-{}.cjs", std::process::id()));
    std::fs::write(
        &path,
        r#"
const {spawnSync} = require("node:child_process");
const original = process.env.PATH;
for (const path of ["", "/no-such-lumen-dir"]) {
  process.env.PATH = path;
  const result = spawnSync("sh", ["-c", "exit 0"]);
  if (result.status !== null || result.error?.code !== "ENOENT") throw Error("inherited PATH");
}
process.env.PATH = original;
const missing = spawnSync("sh", [], {env:{PATH:""}});
if (missing.status !== null || missing.error?.code !== "ENOENT") throw Error("empty PATH");
const found = spawnSync("sh", ["-c", 'printf %s "$MARK"'], {env:{MARK:"ok"}, encoding:"utf8"});
if (found.status !== 0) throw found.error;
console.log(found.stdout);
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
