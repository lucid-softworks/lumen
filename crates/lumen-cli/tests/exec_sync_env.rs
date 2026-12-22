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
            ["-e", `console.log("LUMEN_PROBE" in process.env, process.env.LUMEN_PROBE)`],
            { ...options, encoding: "utf8" }).trim());
        const env = { ...process.env };
        delete env.LUMEN_PROBE;
        probe({ env });
        probe({ env: { ...env, LUMEN_PROBE: undefined } });
        probe({ env: { ...env, LUMEN_PROBE: "undefined" } });
        probe({ env: { ...env, LUMEN_PROBE: "child" } });
        let reads = 0;
        probe({ env: { ...env, get LUMEN_PROBE() { return `read ${++reads}`; } } });
        probe({});
        process.env = { ...env, LUMEN_PROBE: "replaced" };
        probe({});
    "#);
    assert_eq!(
        lines,
        [
            "false undefined",
            "false undefined",
            "true undefined",
            "true child",
            "true read 1",
            "true parent",
            "true replaced"
        ]
    );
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
        probe({ env: { ...env, LUMEN_PROBE: undefined } });
        probe({ env: { ...env, LUMEN_PROBE: "undefined" } });
        probe({ env: { ...env, LUMEN_PROBE: "child" } });
        let reads = 0;
        probe({ env: { ...env, get LUMEN_PROBE() { return `read ${++reads}`; } } });
        probe({});
        process.env = { ...env, LUMEN_PROBE: "replaced" };
        probe({});
    "#);
    assert_eq!(
        lines,
        [
            "unset",
            "unset",
            "undefined",
            "child",
            "read 1",
            "parent",
            "replaced"
        ]
    );
}
