#![cfg(unix)]

use std::{fs, process::Command};

#[test]
fn rmdir_only_removes_directories() {
    let root =
        std::env::temp_dir().join(format!("lumen-rmdir_not_directory-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(
        root.join("main.mjs"),
        r#"
    import fs from "node:fs";
    fs.writeFileSync("file", "x");
    fs.mkdirSync("target");
    fs.writeFileSync("target/child", "x");
    fs.symlinkSync("target", "link");
    const variants = {
      sync: (path, options) => fs.rmdirSync(path, options),
      callback: (path, options) => new Promise((resolve, reject) =>
        fs.rmdir(path, options, (err) => err ? reject(err) : resolve())),
      promise: (path, options) => fs.promises.rmdir(path, options),
    };
    for (const [name, rmdir] of Object.entries(variants)) {
      const fails = async (path, options, code, syscall = "rmdir") => {
        const label = `${name} ${path} ${JSON.stringify(options)}`;
        let err;
        try { await rmdir(path, options); } catch (e) { err = e; }
        if (err?.code !== code || !(err.errno < 0) || err.syscall !== syscall || err.path !== path)
          throw Error(`${label}: wrong error ${err?.code} ${err?.errno} ${err?.syscall} ${err?.path}`);
      };
      for (const options of [{}, {recursive: true}]) {
        for (const path of ["file", "link", "link/"]) await fails(path, options, "ENOTDIR");
        if (fs.readFileSync("file", "utf8") !== "x") throw Error(`${name}: file changed`);
        if (!fs.lstatSync("link").isSymbolicLink()) throw Error(`${name}: link removed`);
        if (!fs.existsSync("target/child")) throw Error(`${name}: link target emptied`);
      }
      await fails("target", {}, "ENOTEMPTY");
      await fails("missing", {}, "ENOENT");
      await fails("file/child", {}, "ENOTDIR");
      if (name !== "promise") {
        await fails("missing", {recursive: true}, "ENOENT", "lstat");
        await fails("file/child", {recursive: true}, "ENOTDIR", "lstat");
      }
      fs.mkdirSync("empty");
      await rmdir("empty", {});
      fs.mkdirSync("tree/child", {recursive: true});
      await rmdir("tree", {recursive: true});
      if (fs.existsSync("empty") || fs.existsSync("tree")) throw Error(`${name}: directory kept`);
    }
    fs.rmSync("file");
    if (fs.existsSync("file")) throw Error("rmSync kept the file");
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
