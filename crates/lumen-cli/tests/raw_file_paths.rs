#![cfg(unix)]

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::process::Command;

#[test]
fn distinct_buffer_paths_keep_their_original_bytes() {
    let root = std::env::temp_dir().join(format!("lumen-byte-paths-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&root)
        .args([
            "-e",
            r#"
            const fs = require("node:fs");
            const a = Buffer.from([0xe9]), b = Buffer.from([0xea]);
            fs.writeFileSync(a, "a");
            fs.writeFileSync(b, "b");
            fs.appendFileSync(b, "c");
            if (fs.readFileSync(a, "utf8") !== "a" || fs.readFileSync(b).toString() !== "bc")
              throw Error("aliased byte paths");
            "#,
        ])
        .output()
        .unwrap();
    let a = std::fs::read(root.join(OsStr::from_bytes(&[0xe9])));
    let b = std::fs::read(root.join(OsStr::from_bytes(&[0xea])));
    std::fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(a.unwrap(), b"a");
    assert_eq!(b.unwrap(), b"bc");
}
