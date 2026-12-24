#[cfg(unix)]
#[test]
fn child_signals() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            r##"
const {spawn} = require("node:child_process");
const child = spawn("sh", ["-c", 'trap "exit 143" TERM; echo ready; read line']);
child.stdout.once("data", () => {
  console.log(child.kill(0), child.killed);
  child.kill("SIGTERM");
});
child.on("exit", (code, signal) => console.log("exit", code, signal));
child.on("close", (code, signal) => {
  console.log("close", code, signal, child.kill());
  const other = spawn("sh", ["-c", "kill -TERM $$"]);
  other.on("close", () => console.log(other.exitCode, other.signalCode));
});
"##,
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "true false\nexit 143 null\nclose 143 null false\nnull SIGTERM",
        "{output:?}"
    );
}
