use std::{fs, process::Command};

#[test]
fn custom_export_conditions_are_scoped_to_each_resolution() {
    let root = std::env::temp_dir().join(format!("lumen-conditions-{}", std::process::id()));
    let pkg = root.join("node_modules/example");
    fs::create_dir_all(&pkg).unwrap();
    fs::write(
        pkg.join("package.json"),
        r#"{"exports":{
        ".":{"custom":{"node":"./custom.js"},"default":"./default.js"},
        "./*":[{"custom":"./*.js","default":"./default.js"}]
    }}"#,
    )
    .unwrap();
    for name in ["custom.js", "default.js"] {
        fs::write(pkg.join(name), "").unwrap();
    }
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&root)
        .args(["-e",r#"
            const options = {conditions:["custom"]};
            const resolve = opts => Bun.resolveSync("example",process.cwd(),opts);
            if (!resolve({conditions:[]}).endsWith("default.js")
                || !resolve(options).endsWith("custom.js")
                || !resolve().endsWith("default.js")) throw Error("conditions");
            Bun.resolve("example/custom",process.cwd(),options).then(file => console.log(file.endsWith("custom.js")));
        "#])
        .output().unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "true");
}
