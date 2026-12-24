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
