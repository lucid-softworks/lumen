#![cfg(unix)]

use std::{fs, process::Command};

#[test]
fn rm_dot_errno() {
    let root = std::env::temp_dir().join(format!("lumen-rm_dot_errno-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(root.join("main.mjs"), r#"
    import fs from "node:fs";
    fs.mkdirSync("dir/child", {recursive:true});
    const opts = {recursive:true, force:true};
    fs.rmSync("missing/.", opts);
    for (const remove of [() => fs.rmSync("dir/.", opts), () => fs.promises.rm("dir/.", opts)]) {
      let err;
      try { await remove(); } catch (e) { err = e; }
      if (err?.code !== "EINVAL" || err.errno !== -22 || err.syscall !== "rm" || err.path !== "dir/.")
        throw Error("wrong removal error");
      if (!fs.existsSync("dir/child")) throw Error("removed children before rejection");
    }
    "#).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&root)
        .arg("main.mjs")
        .output()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
}
