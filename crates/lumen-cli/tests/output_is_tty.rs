use std::process::Command;

#[test]
fn redirected_output_has_no_tty_flag() {
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            "console.log(process.stdout.isTTY, process.stderr.isTTY)",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "undefined undefined"
    );
}
