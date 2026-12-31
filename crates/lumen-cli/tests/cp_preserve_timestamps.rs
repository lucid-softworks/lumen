#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::{fs, process::Command};

#[test]
fn cp_preserve_timestamps() {
    let root = std::env::temp_dir().join(format!(
        "lumen-cp_preserve_timestamps-{}",
        std::process::id()
    ));
    fs::create_dir(&root).unwrap();
    fs::write(
        root.join("main.mjs"),
        r#"
        import fs from "node:fs";
        fs.mkdirSync("src");
        fs.writeFileSync("src/file","1");
        const options = {preserveTimestamps:true};
        for (const [path, copy] of [
            ["single", () => fs.cpSync("src/file","single",options)],
            ["tree/file", () => fs.cpSync("src","tree",{...options,recursive:true})],
            ["copy", () => fs.promises.cp("src/file","copy",options)],
        ]) {
            fs.utimesSync("src/file", 1000000000, 1000000010);
            await copy();
            const result = fs.statSync(path);
            if (result.atimeMs !== 1000000000000 || result.mtimeMs !== 1000000010000)
                throw Error("timestamps " + path + " " + result.atimeMs + " " + result.mtimeMs);
        }
    "#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&root)
        .arg("main.mjs")
        .output()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
}
