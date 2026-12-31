#[cfg(unix)]
#[test]
fn worker_exec_env() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            r##"
const { Worker } = require("node:worker_threads");
const worker = new Worker(`
  const { parentPort } = require("node:worker_threads");
  const { execFile } = require("node:child_process");
  process.env.LUMEN_TEST_LOCAL = "local";
  const args = ["-c", 'echo "$LUMEN_TEST_WHO:$LUMEN_TEST_LOCAL"'];
  execFile("sh", args, (err, out) => {
    if (err) throw err;
    execFile("sh", args, {env: {LUMEN_TEST_WHO: "override"}}, (err, other) => {
      if (err) throw err;
      parentPort.postMessage(out.trim() + "/" + other.trim());
    });
  });
`, {eval: true, env: {LUMEN_TEST_WHO: "worker"}});
worker.on("message", result => console.log(result));
"##,
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "worker:local/override:",
        "{output:?}"
    );
}
