#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires strace with clone3 fault injection and a libc using clone3"]
fn worker_creation_failure_is_a_startup_error() {
    for attempt in [1, 2] {
        let output = std::process::Command::new("strace")
            .args(["-qq", "-e", "trace=clone3", "-e"])
            .arg(format!("inject=clone3:error=EAGAIN:when={attempt}"))
            .args([
                "-o",
                "/dev/null",
                env!("CARGO_BIN_EXE_lumen-cli"),
                "-e",
                "console.log('started')",
            ])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(output.stdout.is_empty());
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("cannot start runtime worker pool")
        );
    }
}
