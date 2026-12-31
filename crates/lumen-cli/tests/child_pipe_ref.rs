use std::process::Command;

#[test]
fn pipe_handles_keep_the_loop_alive_independently() {
    let cli = env!("CARGO_BIN_EXE_lumen-cli");
    // A bounded child writes to both pipes. An unref'd handle should still deliver data
    // while a different ref'd handle keeps the parent running.
    let source = r#"
        const c = require('node:child_process').spawn(process.execPath, [
            '-e', 'setTimeout(() => { console.log("ready-out"); console.error("ready-err"); }, 350)'
        ]);
        const handles = [c.stdin, c.stdout, c.stderr];
        c.stdout.on('data', d => console.log(String(d).trim()));
        c.stderr.on('data', d => console.log(String(d).trim()));
        for (const h of handles) {
            if (h.unref() !== h || h.ref() !== h || h.unref() !== h) throw Error('not chainable');
        }
        if (MODE === 'process') c.on('exit', () => console.log('child-exited'));
        else {
            if (MODE === 'stdout') c.stdout.ref();
            if (MODE === 'stderr') c.stderr.ref();
            c.ref();
            c.unref();
        }
    "#;
    for mode in ["none", "stdout", "stderr", "process"] {
        let result = Command::new(cli)
            .args(["-e", &source.replace("MODE", &format!("'{mode}'"))])
            .output()
            .expect("run child pipe ref test");
        let stdout = String::from_utf8_lossy(&result.stdout);
        assert!(result.status.success(), "{mode}: {:?}", result);
        match mode {
            "none" => assert!(stdout.is_empty(), "{mode}: {stdout}"),
            "stdout" => assert!(stdout.contains("ready-out"), "{mode}: {stdout}"),
            "stderr" => assert!(stdout.contains("ready-err"), "{mode}: {stdout}"),
            _ => assert!(stdout.contains("child-exited"), "{mode}: {stdout}"),
        }
    }
}

// libuv distinguishes an unref'd handle from an active write request.
#[cfg(unix)]
#[test]
fn unref_on_stdin_does_not_cancel_an_active_write() {
    let run = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            r#"
            const c = require('node:child_process').spawn('sh', ['-c', 'cat >/dev/null'],
                {stdio: ['pipe', 'ignore', 'ignore']});
            c.unref();
            c.stdin.unref();
            c.stdin.write(Buffer.alloc(524288), () => { console.log('flushed'); c.stdin.end(); });
        "#,
        ])
        .output()
        .unwrap();
    assert!(run.status.success(), "{run:?}");
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "flushed");
}
