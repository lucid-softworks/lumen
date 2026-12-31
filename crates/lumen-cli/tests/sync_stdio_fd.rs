#![cfg(unix)]
use std::{fs, process::Command};

#[test]
fn sync_stdio_duplicates_file_handles_and_preserves_the_parent() {
    let dir = std::env::temp_dir().join(format!("lumen-sync-fd-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("input"), "hello").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli")).current_dir(&dir).args(["-e",r#"
        const fs = require("node:fs");
        const {execFileSync} = require("node:child_process");
        const input = fs.openSync("input", "r"), err = fs.openSync("errors", "w");
        const out = execFileSync("sh", ["-c", "cat; echo child >&2"], {stdio:[input,"pipe",err], encoding:"utf8"});
        fs.writeSync(err, "parent");
        fs.closeSync(input); fs.closeSync(err);
        console.log(out);
    "#]).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"hello\n");
    assert_eq!(fs::read(dir.join("errors")).unwrap(), b"child\nparent");
    fs::remove_dir_all(dir).unwrap();
}
