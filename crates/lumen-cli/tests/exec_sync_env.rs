use std::process::Command;

fn run(source: &str) -> Vec<String> {
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .env("LUMEN_PROBE", "parent")
        .args(["-e", source])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::to_owned)
        .collect()
}

#[test]
fn exec_file_sync_uses_only_the_supplied_environment() {
    let lines = run(r#"
        const { execFileSync } = require("node:child_process");
        const probe = (options) => console.log(execFileSync(process.execPath,
            ["-e", "console.log(String(process.env.LUMEN_PROBE))"],
            { ...options, encoding: "utf8" }).trim());
        const env = { ...process.env };
        delete env.LUMEN_PROBE;
        probe({ env });
        probe({ env: { ...env, LUMEN_PROBE: "child" } });
        probe({});
        process.env = { ...env, LUMEN_PROBE: "replaced" };
        probe({});
    "#);
    assert_eq!(lines, ["undefined", "child", "parent", "replaced"]);
}

#[cfg(unix)]
#[test]
fn exec_sync_uses_only_the_supplied_environment() {
    let lines = run(r#"
        const { execSync } = require("node:child_process");
        const probe = (options) => console.log(execSync('echo "${LUMEN_PROBE-unset}"',
            { ...options, encoding: "utf8" }).trim());
        const env = { ...process.env };
        delete env.LUMEN_PROBE;
        probe({ env });
        probe({ env: { ...env, LUMEN_PROBE: "child" } });
        probe({});
        process.env = { ...env, LUMEN_PROBE: "replaced" };
        probe({});
    "#);
    assert_eq!(lines, ["unset", "child", "parent", "replaced"]);
}
