use std::{fs, process::Command};

#[test]
fn socket_reconnect() {
    let root = std::env::temp_dir().join(format!("lumen-socket_reconnect-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(
        root.join("main.cjs"),
        r#"
    const net = require("node:net");
    const server = net.createServer(peer => peer.end("ok"));
    server.listen(0, "127.0.0.1", () => {
      const options = {host:"127.0.0.1", port:server.address().port};
      const socket = new net.Socket();
      const timeout = setTimeout(() => { socket.destroy(); server.close(); }, 3000);
      socket.on("connect", () => console.log("connected"));
      socket.on("data", chunk => console.log(chunk.toString()));
      socket.connect(options, () => console.log("stale"));
      socket.once("close", () => {
        socket.once("close", () => { clearTimeout(timeout); server.close(); });
        socket.connect(options);
      });
      socket.destroy();
    });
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
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        ["connected", "ok"]
    );
}
