use std::process::Command;

#[test]
fn invalid_tier_threshold_exits_with_a_usage_error() {
    for flag in [
        "--tier-threshold=",
        "--tier-threshold=typo",
        "--tier-threshold=-1",
        "--tier-threshold=4294967296",
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
            .args([flag, "-e", "console.log('should not run')"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{flag}");
        assert!(output.stdout.is_empty(), "{flag}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("invalid --tier-threshold"));
    }
}

#[test]
fn eval_errors_keep_their_exit_status_and_diagnostics() {
    for (script, diagnostic) in [
        ("throw new Error('fixture')", "Uncaught Error: fixture"),
        ("throw 'fixture'", "Uncaught fixture"),
        ("let =", "SyntaxError:"),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
            .args(["-e", script])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{script}");
        assert!(output.stdout.is_empty(), "{script}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(diagnostic),
            "{output:?}"
        );
    }
}
