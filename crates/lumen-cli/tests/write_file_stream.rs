use std::process::Command;

#[test]
fn write_file_consumes_chunks_and_catches_source_errors() {
    let root = std::env::temp_dir().join(format!("lumen-stream-copy-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("input"), [0, 255, 1, 2, 3]).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&root)
        .args([
            "-e",
            r#"
            const fs = require("node:fs");
            fs.promises.writeFile("copy", fs.createReadStream("input", {highWaterMark: 2}))
              .then(() => console.log("copied"));
            fs.promises.writeFile("output", fs.createReadStream("absent"))
              .catch(e => console.log(e.code));
            "#,
        ])
        .output()
        .unwrap();
    let copy = std::fs::read(root.join("copy"));
    std::fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.contains("copied") && stdout.contains("ENOENT"),
        "{stdout}"
    );
    assert_eq!(copy.unwrap(), [0, 255, 1, 2, 3]);
}
