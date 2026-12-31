use std::{fs, process::Command};

#[test]
fn cjs_spread_exports() {
    let root =
        std::env::temp_dir().join(format!("lumen-cjs_spread_exports-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(root.join("main.mjs"), r#"
    import fs from "node:fs";
    fs.writeFileSync("other.mjs", "export function test() {} const a = 3; export {a as alias};");
    fs.writeFileSync("extra.cjs", "exports.extra = 7");
    fs.writeFileSync("mod.cjs", "module.exports = { ...require('./other.mjs'), ...require('./extra.cjs'), local: 4 }");
    const m = await import("./mod.cjs");
    if (typeof m.test !== "function" || m.test !== m.default.test || m.alias !== 3 ||
        m.extra !== 7 || m.local !== 4 || "require" in m) throw Error("spread exports");
    fs.writeFileSync("nested.cjs", "module.exports = { nested: {...require('./other.mjs')} }");
    if ("test" in await import("./nested.cjs")) throw Error("nested export");
    "#).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&root)
        .arg("main.mjs")
        .output()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
}
