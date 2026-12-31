use std::{fs, process::Command};

#[test]
fn package_import_alias() {
    let root =
        std::env::temp_dir().join(format!("lumen-package_import_alias-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(root.join("main.cjs"), r##"
    const fs = require("node:fs");
    fs.mkdirSync("node_modules/dep", {recursive:true});
    fs.mkdirSync("lib");
    fs.writeFileSync("package.json", JSON.stringify({imports:{
      "#dep": {import:"missing", default:"dep"}, "#local/*":"./lib/*.js",
      "#blocked":null, "#bad":"../outside.js"
    }}));
    fs.writeFileSync("node_modules/dep/index.js", "module.exports = {value:123}");
    fs.writeFileSync("lib/item.js", "module.exports = 42");
    fs.writeFileSync("lib/run.cjs", [
      'if (require("#dep") !== require("dep") || require("#dep").value !== 123) throw Error("dep");',
      'if (require("#local/item") !== 42 || require.resolve("#local/item") !== require.resolve("./item")) throw Error("local");',
      'for (const [spec, expected] of [["#blocked", "ERR_PACKAGE_IMPORT_NOT_DEFINED"], ["#bad", "ERR_INVALID_PACKAGE_TARGET"]]) {',
      '  let code; try { require(spec); } catch (err) { code = err.code; }',
      '  if (code !== expected) throw Error(spec);',
      '}'
    ].join("\n"));
    require("./lib/run.cjs");
    "##).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&root)
        .arg("main.cjs")
        .output()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
}
