use std::{fs, process::Command};

#[test]
fn parse_env_quotes() {
    let root = std::env::temp_dir().join(format!("lumen-parse_env_quotes-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(
        root.join("main.cjs"),
        r#"
    const fs = require("node:fs");
    const {parseEnv} = require("node:util");
    const text = 'LUMEN_EXAMPLE="abc"def"\nLUMEN_OTHER=\'a"b\' # comment\nLUMEN_MULTI="one\ntwo"\n';
    fs.writeFileSync("fixture.env", text);
    process.loadEnvFile("fixture.env");
    const parsed = parseEnv(text);
    for (const [key, expected] of Object.entries({
      LUMEN_EXAMPLE:'abc"def', LUMEN_OTHER:'a"b', LUMEN_MULTI:"one\ntwo"
    })) {
      if (parsed[key] !== expected || process.env[key] !== expected) throw Error(key);
    }
    "#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&root)
        .arg("main.cjs")
        .output()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
}
