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

#[test]
fn spawn_sync_uses_the_current_environment_and_explicit_overrides() {
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            r#"
            const {spawnSync} = require("node:child_process");
            process.env.LUMEN_EXAMPLE = "first";
            process.env = {...process.env, LUMEN_EXAMPLE: "second"};
            for (const options of [{}, {env:process.env}, {env:{LUMEN_EXAMPLE:"third"}}, {}]) {
                const result = spawnSync(process.execPath,
                    ["-e", "console.log(process.env.LUMEN_EXAMPLE)"], options);
                if (result.status !== 0) throw result.error || Error(String(result.stderr));
                console.log(String(result.stdout).trim());
            }
        "#,
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .collect::<Vec<_>>(),
        ["second", "second", "third", "second"]
    );
}
