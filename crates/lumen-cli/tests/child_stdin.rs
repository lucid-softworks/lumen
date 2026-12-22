#[cfg(unix)]
#[test]
fn broken_pipe_reports_epipe_to_write_callback_and_error_listener() {
    let run = std::process::Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            r#"
            // Signal only after closing stdin, then stay alive until the write completes.
            const child = require('node:child_process').spawn('sh', [
                '-c', 'exec 0<&-; echo ready; exec sleep 5'
            ]);
            child.stdin.on('error', err => console.log('error', err.code));
            child.stdout.once('data', () => {
                child.stdin.write('hello', err => {
                    console.log('callback', err?.code);
                    child.kill();
                });
            });
            "#,
        ])
        .output()
        .unwrap();
    assert!(run.status.success(), "{run:?}");
    let stdout = String::from_utf8_lossy(&run.stdout);
    let mut lines: Vec<_> = stdout.lines().collect();
    lines.sort_unstable();
    assert_eq!(lines, ["callback EPIPE", "error EPIPE"]);
}
