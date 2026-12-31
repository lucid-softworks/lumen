use std::{fs, process::Command};

#[test]
fn require_resolve_paths() {
    let root = std::env::temp_dir().join(format!(
        "lumen-require_resolve_paths-{}",
        std::process::id()
    ));
    fs::create_dir(&root).unwrap();
    fs::write(root.join("main.cjs"), r#"
    const fs = require("node:fs");
    const path = require("node:path");
    for (const dir of ["one", "two"]) {
      fs.mkdirSync(dir + "/node_modules/fixture-pkg", {recursive:true});
      fs.writeFileSync(dir + "/node_modules/fixture-pkg/index.js", "");
      fs.writeFileSync(dir + "/bar.js", "");
    }
    const paths = ["missing", "two", "one"].map(dir => path.resolve(dir));
    for (const [spec, file] of [["./bar", "bar.js"], ["fixture-pkg", "node_modules/fixture-pkg/index.js"]]) {
      if (require.resolve(spec, {paths}) !== fs.realpathSync("two/" + file)) throw Error(spec);
    }
    fs.writeFileSync("local.js", "");
    let code;
    try { require.resolve("./local", {paths: []}); } catch (e) { code = e.code; }
    if (code !== "MODULE_NOT_FOUND" || !require.resolve("./local")) throw Error("unexpected fallback");
    "#).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&root)
        .arg("main.cjs")
        .output()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
}
