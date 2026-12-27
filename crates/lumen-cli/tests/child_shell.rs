#[test]
fn shell_apis_run_compound_commands() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            r#"
const cp = require("node:child_process");
const command = "echo one&&echo two";
const clean = s => String(s).trim().split(/\s+/).join("-");
console.log(clean(cp.execSync(command, { encoding: "utf8" })));
console.log(clean(cp.spawnSync("echo", ["one&&echo", "two"], {shell:true}).stdout));
const shell = process.platform === "win32" ? "cmd.exe" : "/bin/sh";
console.log(clean(cp.execSync(command, {shell})));
cp.exec(command, (err, stdout) => { if (err) throw err; console.log(clean(stdout)); });
const child = cp.spawn(command, {shell:true});
let out = "";
child.stdout.on("data", data => out += data);
child.on("close", () => console.log(clean(out)));
"#,
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .collect::<Vec<_>>(),
        ["one-two"; 5],
        "{output:?}"
    );
}

#[cfg(unix)]
#[test]
fn child_close_waits_for_both_inherited_pipes() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            r#"
            const { spawn } = require("node:child_process");
            // The shell exits first. Its descendant still holds both pipe writers.
            const child = spawn("/bin/sh", ["-c", "(sleep 0.15; printf late; printf err >&2) &"]);
            let out = "", err = "";
            child.stdout.on("data", chunk => out += chunk);
            child.stderr.on("data", chunk => err += chunk);
            child.on("exit", () => console.log("exit"));
            child.on("close", () => console.log("close", out, err));
            "#,
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "exit\nclose late err\n"
    );
}
