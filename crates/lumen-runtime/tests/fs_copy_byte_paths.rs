#![cfg(unix)]

use lumen_runtime::Runtime;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;

#[test]
fn copy_file_preserves_buffer_path_bytes() {
    let dir = std::env::temp_dir().join(format!("lumen-copy-bytes-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let source = dir.join(OsStr::from_bytes(b"src-\xff"));
    let target = dir.join(OsStr::from_bytes(b"dst-\xfe"));
    // Some filesystems reject non-UTF-8 names even for native calls.
    if let Err(error) = std::fs::write(&source, b"original") {
        std::fs::write(dir.join("control"), b"ok").unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        if cfg!(target_os = "macos") && matches!(error.raw_os_error(), Some(22 | 92)) {
            return;
        }
        panic!("native byte path: {error}");
    }
    std::fs::write(dir.join("plain"), b"copy").unwrap();
    let script = format!(
        r#"
        import fs from "node:fs";
        const base = {dir:?} + "/";
        const bytes = (name, byte) => Buffer.concat([Buffer.from("!" + base + name), Buffer.from([byte, 33])]).subarray(1, -1);
        fs.copyFileSync(base + "plain", bytes("dst-", 254));
        await new Promise((resolve, reject) =>
            fs.copyFile(bytes("dst-", 254), bytes("callback-", 253), fs.constants.COPYFILE_EXCL,
                err => err ? reject(err) : resolve()));
        await fs.promises.copyFile(bytes("src-", 255), base + "result");
        "#
    );
    let result = Runtime::new()
        .eval_module(&script, "fs_copy_byte_paths.mjs")
        .map(|_| ());
    let copied = std::fs::read(target);
    let callback = std::fs::read(dir.join(OsStr::from_bytes(b"callback-\xfd")));
    let returned = std::fs::read(dir.join("result"));
    std::fs::remove_dir_all(&dir).unwrap();
    result.unwrap();
    assert_eq!(copied.unwrap(), b"copy");
    assert_eq!(callback.unwrap(), b"copy");
    assert_eq!(returned.unwrap(), b"original");
}
