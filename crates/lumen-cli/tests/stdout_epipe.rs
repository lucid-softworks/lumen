#![cfg(unix)]
use std::process::{Command, Stdio};

#[test]
fn closed_stdout_emits_epipe() {
    for write in ["console.log('data')", "process.stdout.write('data')"] {
        let script = format!(
            r#"
            process.stdout.once("error", e => {{ console.error(e.code, e.syscall); process.exit(0); }});
            setTimeout(() => {write}, 50);
            setTimeout(() => process.exit(2), 500);
        "#
        );
        let mut child = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
            .args(["-e", &script])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        drop(child.stdout.take());
        let result = child.wait_with_output().unwrap();
        assert!(result.status.success(), "{result:?}");
        assert_eq!(
            String::from_utf8(result.stderr).unwrap().trim(),
            "EPIPE write"
        );
    }
}
