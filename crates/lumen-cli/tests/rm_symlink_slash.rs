#![cfg(unix)]

use std::{fs, process::Command};

#[test]
fn rm_symlink_slash() {
    let root = std::env::temp_dir().join(format!("lumen-rm_symlink_slash-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(
        root.join("main.mjs"),
        r#"
        import fs from "node:fs";
        fs.mkdirSync("target");
        fs.writeFileSync("target/keep", "safe");
        fs.symlinkSync("target", "link");
        for (const remove of [
            () => fs.rmSync("link/", {recursive:true}),
            () => fs.promises.rm("link///", {recursive:true,force:true}),
        ]) {
            let code;
            try { await remove(); } catch (error) { code = error.code; }
            if (code !== "ENOTDIR" || fs.readlinkSync("link") !== "target"
                || fs.readFileSync("target/keep","utf8") !== "safe") throw Error("unsafe removal");
        }
        fs.rmSync("link", {recursive:true});
        if (fs.existsSync("link") || !fs.existsSync("target/keep")) throw Error("unlink");
        fs.rmSync("target/", {recursive:true});
        if (fs.existsSync("target")) throw Error("directory removal");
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
