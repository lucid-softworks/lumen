use std::{fs, process::Command};

#[test]
fn worker_broadcast() {
    let root = std::env::temp_dir().join(format!("lumen-worker_broadcast-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(
        root.join("main.cjs"),
        r#"
    const {Worker, BroadcastChannel} = require("node:worker_threads");
    const receiver = new BroadcastChannel("demo");
    const other = new BroadcastChannel("different");
    other.onmessage = () => console.log("wrong channel");
    const worker = new Worker(`
      const {parentPort, BroadcastChannel} = require("node:worker_threads");
      const channel = new BroadcastChannel("demo");
      const timer = setTimeout(() => process.exit(1), 3000);
      channel.onmessage = e => {
        channel.postMessage({reply: e.data.value});
        channel.close();
        clearTimeout(timer);
      };
      parentPort.postMessage("ready");
    `, {eval:true});
    worker.on("message", () => {
      const message = {value: 42};
      receiver.postMessage(message);
      message.value = 0;
    });
    receiver.onmessage = e => {
      console.log(e.data.reply);
      receiver.close();
      other.close();
    };
    "#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&root)
        .arg("main.cjs")
        .output()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), "42");
}
