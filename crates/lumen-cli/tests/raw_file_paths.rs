#![cfg(unix)]

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::process::Command;

#[test]
fn distinct_buffer_paths_keep_their_original_bytes() {
    let root = std::env::temp_dir().join(format!("lumen-byte-paths-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    // Check the same filesystem with native calls before testing the JS bridge.
    // Some macOS volumes reject non-UTF-8 names even when the directory is writable.
    let paths = [0xe9, 0xea].map(|byte| root.join(OsStr::from_bytes(&[byte])));
    for path in &paths {
        if let Err(err) = std::fs::File::create_new(path) {
            // Darwin EINVAL and EILSEQ. Other failures, including aliasing, should fail the test.
            if cfg!(target_os = "macos") && matches!(err.raw_os_error(), Some(22 | 92)) {
                std::fs::File::create_new(root.join("ascii-control")).unwrap();
                eprintln!("Skipping byte paths: native create_new({path:?}) failed: {err}");
                std::fs::remove_dir_all(&root).unwrap();
                return;
            }
            panic!("native create_new({path:?}) failed: {err}");
        }
    }
    for path in &paths {
        std::fs::remove_file(path).unwrap();
    }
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
    let a = std::fs::read(&paths[0]);
    let b = std::fs::read(&paths[1]);
    std::fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(a.unwrap(), b"a");
    assert_eq!(b.unwrap(), b"bc");
}
