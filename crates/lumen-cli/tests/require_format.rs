use std::{fs, process::Command};

#[test]
fn require_reports_explicit_formats_to_load_hooks() {
    let dir = std::env::temp_dir().join(format!("lumen-require-format-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("value.cjs"), "module.exports = 7").unwrap();
    fs::write(dir.join("value.json"), r#"{"n":42}"#).unwrap();
    fs::write(
        dir.join("entry.cjs"),
        r#"
        const {registerHooks} = require("node:module");
        registerHooks({load(url, context, next) {
            const result = next(url, context);
            console.log(context.format, result.format);
            return result;
        }});
        console.log(require("./value.cjs"), require("./value.json").n);
    "#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&dir)
        .arg("entry.cjs")
        .output()
        .unwrap();
    fs::remove_dir_all(dir).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout)
            .trim()
            .replace("\r\n", "\n"),
        "commonjs commonjs\njson json\n7 42"
    );
}
