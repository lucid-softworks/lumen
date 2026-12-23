use std::process::Command;

#[test]
fn message_listener_keeps_unref_worker_alive_until_delivery() {
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            r#"
        const {Worker} = require("node:worker_threads");
        const worker = new Worker(`
            const {parentPort} = require("node:worker_threads");
            parentPort.on("message", () => parentPort.postMessage("pong"));
            setTimeout(() => process.exit(1), 3000);
        `, {eval:true});
        worker.unref();
        worker.once("message", result => console.log(result));
        worker.on("exit", () => console.log("unexpected exit"));
        worker.postMessage("go");
    "#,
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "pong");
}
