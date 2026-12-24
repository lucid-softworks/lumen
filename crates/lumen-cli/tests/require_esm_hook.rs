use std::{fs, process::Command};

#[test]
fn require_esm_preserves_hook_source_and_module_identity() {
    let dir = std::env::temp_dir().join(format!("lumen-esm-hook-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("value.mjs"), "export default 42").unwrap();
    fs::write(
        dir.join("other.mjs"),
        "import n from './value.mjs'; export default n + 1",
    )
    .unwrap();
    fs::write(dir.join("entry.cjs"), r#"
        require("node:module").registerHooks({load(url, ctx, next) {
            const result = next(url, ctx);
            if (ctx.format !== "module" || result.format !== "module") throw Error("format");
            if (url.endsWith("other.mjs")) result.source = result.source.replace("+ 1", "+ 2");
            return result;
        }});
        const first = require("./value.mjs");
        console.log(first.default, require("./other.mjs").default, first === require("./value.mjs"));
    "#).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&dir)
        .arg("entry.cjs")
        .output()
        .unwrap();
    fs::remove_dir_all(dir).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "42 44 true");
}
