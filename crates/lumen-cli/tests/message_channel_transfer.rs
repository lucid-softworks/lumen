use std::{fs, process::Command};

#[test]
fn message_channel_transfer() {
    let root = std::env::temp_dir().join(format!(
        "lumen-message_channel_transfer-{}",
        std::process::id()
    ));
    fs::create_dir(&root).unwrap();
    fs::write(
        root.join("main.cjs"),
        r#"
    const {MessageChannel} = require("node:worker_threads");
    const {port1, port2} = new MessageChannel();
    const b = Buffer.alloc(9);
    b.write("some text");
    for (const [value, list] of [[b, [b.buffer, b.buffer]], [() => {}, [b.buffer]]]) {
      let caught;
      try { port1.postMessage(value, list); } catch (e) { caught = e.name; }
      if (caught !== "DataCloneError" || b.byteLength !== 9) throw Error("premature detach");
    }
    const view = new Uint8Array(b.buffer, 5, 4);
    port2.onmessage = ({data}) => {
      if (data.b.buffer !== data.view.buffer || data.view.byteOffset !== 5) throw Error("view");
      console.log(Buffer.from(data.b).toString());
      port1.close(); port2.close();
    };
    port1.postMessage({b, view}, [b.buffer]);
    if (b.byteLength !== 0 || view.byteLength !== 0) throw Error("still attached");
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
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim(),
        "some text"
    );
}
