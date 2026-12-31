use std::{fs, process::Command};

#[test]
fn dot_and_parent_requests_use_the_callers_directory() {
    let root = std::env::temp_dir().join(format!("lumen-cjs-dot-{}", std::process::id()));
    let app = root.join("app");
    let other = root.join("other");
    fs::create_dir_all(&app).unwrap();
    fs::create_dir(&other).unwrap();
    fs::write(root.join("app.js"), "throw Error('sibling file')").unwrap();
    fs::write(app.join("index.js"), "module.exports = 43").unwrap();
    fs::write(root.join("index.js"), "module.exports = 41").unwrap();
    fs::write(other.join("entry.js"), "module.exports = 42").unwrap();
    fs::write(
        other.join("package.json"),
        r#"{"main":"entry.js","exports":"./unused.js"}"#,
    )
    .unwrap();
    fs::write(
        app.join("check.cjs"),
        r#"
        const assert = require("node:assert/strict");
        assert.equal(require("."), 43);
        assert.equal(require.resolve("."), require.resolve("./index.js"));
        assert.equal(require("./"), 43);
        assert.equal(require(".."), 41);
        assert.equal(require.resolve(".."), require.resolve("../index.js"));
        assert.equal(require("../"), 41);
        assert.equal(require.resolve("..", {paths:["app/nested"]}), require.resolve("./index.js"));
        assert.throws(() => require.resolve("..", {paths:[]}), {code:"MODULE_NOT_FOUND"});
        assert.equal(require.resolve(".", {paths:["other"]}), require.resolve("../other/entry.js"));
        assert.throws(() => require.resolve(".", {paths:[]}), {code:"MODULE_NOT_FOUND"});
        "#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&root)
        .arg("app/check.cjs")
        .output()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
}
