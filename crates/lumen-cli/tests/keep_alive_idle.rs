#![cfg(target_os = "linux")]

use std::{fs, process::Command};

#[test]
fn keep_alive_idle() {
    let root = std::env::temp_dir().join(format!("lumen-keep_alive_idle-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(root.join("main.cjs"), r#"
    const net = require("node:net");
    const server = net.createServer().listen(0, "127.0.0.1", () => {
      const s = net.connect(server.address().port, "127.0.0.1", () => {
        try {
          if (s.setKeepAlive(true, 400) !== s || s.setKeepAlive(true, 1500) !== s) throw Error("chain");
          try { s.setKeepAlive(true, 99999999); }
          catch (e) {
            if (e.code !== "EINVAL" || e.syscall !== "setsockopt") throw e;
            console.log("rejected");
          }
        } finally { s.destroy(); server.close(); }
      });
    });
    "#).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&root)
        .arg("main.cjs")
        .output()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"rejected\n");
}
