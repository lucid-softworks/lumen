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

#[cfg(unix)]
#[test]
fn node_advanced_ipc() {
    if std::process::Command::new("node")
        .arg("-v")
        .output()
        .is_err()
    {
        return;
    }
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            r##"
const {spawn} = require("node:child_process");
const options = {stdio:["ignore","pipe","inherit","ipc"], serialization:"advanced"};
const child = spawn("node", ["-e", `
  const timeout = setTimeout(() => process.exit(3), 5000);
  process.once("message", value => {
    clearTimeout(timeout);
    if (!(value instanceof Map)) process.exit(2);
    console.log("stdout");
    process.send(value);
    process.send([1,2,3], () => process.disconnect());
  });
`], options);
let stdout = "";
child.stdout.on("data", data => stdout += data);
child.on("message", v => console.log(v instanceof Map ? v.get("π").text : v.join("-")));
child.on("close", () => console.log(child.connected, stdout.trim()));
child.send(new Map([["π", {text:"héllo"}]]));
"##,
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "héllo\n1-2-3\nfalse stdout",
        "{output:?}"
    );
}

#[cfg(unix)]
#[test]
fn advanced_channel_reassembles_frames_and_rejects_invalid_data() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            r##"
const {spawn} = require("node:child_process");
const child = spawn("sh", ["-c", String.raw`
  printf '\000\000' >&3
  sleep 0.1
  printf '\000\003\377\017T\000\000\000\003\377\017F\000\000\000\003bad' >&3
`], {stdio:["ignore","ignore","inherit","ipc"], serialization:"advanced"});
child.on("message", m => console.log(m));
child.on("error", e => console.log(e.message));
child.on("disconnect", () => console.log("disconnected"));
"##,
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "true\nfalse\nInvalid advanced IPC message\ndisconnected",
        "{output:?}"
    );
}
