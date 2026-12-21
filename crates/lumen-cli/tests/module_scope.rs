use std::process::Command;

#[test]
fn relative_entry_inherits_package_type_above_the_working_directory() {
    let root = std::env::temp_dir().join(format!("lumen-cli-package-scope-{}", std::process::id()));
    let cwd = root.join("src");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::write(root.join("package.json"), r#"{"type":"module"}"#).unwrap();
    std::fs::write(
        cwd.join("entry.js"),
        "console.log(await Promise.resolve('ready'));",
    )
    .unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&cwd)
        .arg("entry.js")
        .output()
        .unwrap();
    std::fs::remove_dir_all(root).unwrap();

    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), "ready");
}
