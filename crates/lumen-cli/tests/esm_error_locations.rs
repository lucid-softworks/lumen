use std::{fs, process::Command};

#[test]
fn esm_error_locations() {
    let root =
        std::env::temp_dir().join(format!("lumen-esm_error_locations-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(
        root.join("main.cjs"),
        r#"
    const fs = require("node:fs");
    fs.writeFileSync("foo.mjs", "\nimport './bar.mjs'");
    fs.writeFileSync("bar.mjs", "const x = 1;\n\nthrow new Error('bar failed')");
    import("./foo.mjs").catch(error => console.log(error.stack));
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
    let stack = String::from_utf8(output.stdout).unwrap();
    assert!(stack.contains("bar failed"), "{stack}");
    assert!(
        stack.find("bar.mjs:3").unwrap() < stack.find("foo.mjs:2").unwrap(),
        "{stack}"
    );
}
