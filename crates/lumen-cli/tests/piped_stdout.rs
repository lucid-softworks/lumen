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

#[test]
fn stdio_write_callbacks_run_after_the_write_and_can_set_exit_status() {
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            r#"
            process.stdout.write("prefix ", "utf8", error => console.log("first", error));
            process.stderr.write("", () => {
                process.stdout.write("", () => process.exit(7));
            });
            console.log("sync");
            "#,
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(7), "{output:?}");
    assert_eq!(output.stdout, b"prefix sync\nfirst null\n");
    assert!(output.stderr.is_empty(), "{output:?}");
}

#[cfg(target_os = "linux")]
#[test]
fn full_stdout_reports_enospc_to_callback_before_error_event() {
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            r#"
            process.stdout.on("error", e => console.error("event", e.code));
            const ok = process.stdout.write("hello", e => console.error("callback", e && e.code));
            console.error("sync", ok);
            "#,
        ])
        .stdout(
            std::fs::File::options()
                .write(true)
                .open("/dev/full")
                .unwrap(),
        )
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        output.stderr,
        b"sync false\ncallback ENOSPC\nevent ENOSPC\n"
    );
}
