use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn process_stdin_streams_piped_input() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            r#"const chunks=[]; process.stdin.on("data", c => chunks.push(c)); process.stdin.on("end", () => console.log(Buffer.concat(chunks).toString()))"#,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn lumen-cli");

    child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(b"streamed input")
        .expect("write stdin");
    let output = child.wait_with_output().expect("wait for lumen-cli");

    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "streamed input\n"
    );
}

#[test]
fn read_sync_handles_stdin_and_pending_readline_input() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            r#"
            const fs = require("node:fs");
            const b = Buffer.alloc(6, 46);
            console.log(fs.readSync(0, b, 1, 4, null), b.toString());
            const rl = require("node:readline").createInterface({input:process.stdin});
            try { fs.readSync(0, b, 0, 1, null); }
            catch (e) { console.log(e.code, e.syscall); }
            rl.close();
        "#,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"abcd").unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "4 .abcd.\nEAGAIN read\n"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn explicit_dev_stdin_reads_piped_script() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .arg("/dev/stdin")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"console.log(1)")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"1\n");
}
