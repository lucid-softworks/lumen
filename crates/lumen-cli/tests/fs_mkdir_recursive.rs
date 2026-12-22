use std::{fs, process::Command};

#[test]
fn recursive_mkdir_accepts_dot_segments() {
    let root = std::env::temp_dir().join(format!("lumen-mkdir-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&root)
        .args([
            "-e",
            r#"
            const fs = require("node:fs");
            const recursive = { recursive: true };
            fs.mkdirSync("./a/b/c/./", recursive);
            fs.mkdirSync("d/./e/.", recursive);
            fs.mkdirSync("f/../g/.", recursive);
            fs.mkdirSync("a/b/c/.", recursive);
            console.log(["a/b/c", "d/e", "f", "g"].map(p => fs.statSync(p).isDirectory()).join());
            "#,
        ])
        .output()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "true,true,true,true"
    );
}
