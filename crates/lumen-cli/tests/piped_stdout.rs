use std::process::Command;

#[test]
fn piped_stdout_has_an_empty_read_side() {
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            "const out = process.stdout; out.write('ok'); console.log(out.read(), out.read(1));",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim(),
        "oknull null"
    );
}
