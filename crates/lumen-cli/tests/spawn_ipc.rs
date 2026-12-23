#[cfg(unix)]
#[test]
fn spawn_ipc() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            r##"
const {spawn} = require("node:child_process");
const child = spawn("sh", ["-c", 'read line <&4; echo "$line" >&4'], {
  stdio: ["ignore","pipe","inherit","ignore","ipc"]
});
console.log(child.connected);
child.on("message", msg => console.log(msg.text));
child.on("close", () => {
  console.log(child.connected);
  const next = spawn("sh", ["-c", 'echo "$NODE_CHANNEL_FD:$NODE_CHANNEL_SERIALIZATION_MODE"'], {
    stdio: ["ignore","pipe","inherit","ipc"], serialization:"advanced"
  });
  next.stdout.on("data", bytes => console.log(String(bytes).trim()));
});
child.send({text:"hello"});
"##,
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "true\nhello\nfalse\n3:advanced",
        "{output:?}"
    );
}
