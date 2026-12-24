use std::process::Command;
use std::time::{Duration, Instant};

fn run(source: &str) -> (String, Duration) {
    let start = Instant::now();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args(["-e", source])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    (stdout.trim().replace("\r\n", "\n"), start.elapsed())
}

#[test]
fn an_abort_timeout_alone_does_not_keep_the_process_alive() {
    // As in Node, not even a handler that is still attached keeps it alive.
    let (stdout, elapsed) = run(r#"
        const removed = AbortSignal.timeout(60_000);
        removed.onabort = () => console.log("unexpected");
        removed.onabort = null;
        AbortSignal.timeout(60_000).addEventListener("abort", () => console.log("unexpected"));
        console.log("done");
    "#);
    assert_eq!(stdout, "done");
    assert!(
        elapsed < Duration::from_secs(30),
        "exited after {elapsed:?}"
    );
}

#[test]
fn an_abort_timeout_fires_while_other_work_is_pending() {
    let (stdout, _) = run(r#"
        const signal = AbortSignal.timeout(1);
        const work = setInterval(() => {}, 1);
        signal.onabort = () => { console.log(signal.reason.name); clearInterval(work); };
    "#);
    assert_eq!(stdout, "TimeoutError");
}
