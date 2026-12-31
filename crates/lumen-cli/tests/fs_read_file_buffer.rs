use std::process::Command;

#[test]
fn read_file_reuses_the_supplied_view() {
    let path =
        std::env::temp_dir().join(format!("lumen-readfile-buffer-{}.txt", std::process::id()));
    std::fs::write(&path, b"hello").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/read_file_buffer.cjs"
        ))
        .arg(&path)
        .output();
    let _ = std::fs::remove_file(path);
    let output = output.unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"readFile buffer passed\n");
}
