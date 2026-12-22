use std::{fs, process::Command};

#[test]
fn package_self_reference() {
    let root = std::env::temp_dir().join(format!(
        "lumen-package_self_reference-{}",
        std::process::id()
    ));
    fs::create_dir(&root).unwrap();
    fs::write(root.join("main.cjs"), r#"
    const fs = require("node:fs");
    fs.mkdirSync("lib");
    fs.writeFileSync("package.json", JSON.stringify({
      name: "@local/example", exports: {".": "./index.js", "./feature": "./feature.js"}
    }));
    fs.writeFileSync("index.js", "module.exports = 42");
    fs.writeFileSync("feature.js", "module.exports = 7");
    fs.writeFileSync("lib/test.cjs", [
      'if (!require.resolve("@local/example").endsWith("index.js")) throw Error("resolve");',
      'if (require("@local/example") !== 42 || require("@local/example/feature") !== 7) throw Error("load");',
      'let code; try { require("@local/example/index.js"); } catch (e) { code = e.code; }',
      'if (code !== "ERR_PACKAGE_PATH_NOT_EXPORTED") throw Error("private");'
    ].join("\n"));
    require("./lib/test.cjs");
    "#).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&root)
        .arg("main.cjs")
        .output()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
}
