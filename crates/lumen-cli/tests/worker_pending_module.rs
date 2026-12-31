use std::{
    fs,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[test]
fn idle_web_worker_reports_unsettled_module_without_stopping_live_workers() {
    let root = std::env::temp_dir().join(format!("lumen-worker-pending-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    for (name, source) in [
        ("idle.mjs", "await new Promise(() => {});"),
        (
            "timer.mjs",
            "await new Promise(resolve => setTimeout(resolve, 25).unref()); postMessage('timer'); close();",
        ),
        (
            "listener.mjs",
            r#"
const value = await new Promise(resolve => {
  addEventListener("message", event => resolve(event.data), { once: true });
  postMessage("ready");
});
postMessage(value);
close();
"#,
        ),
        (
            "onmessage.mjs",
            r#"
const value = await new Promise(resolve => {
  onmessage = event => resolve(event.data);
  postMessage("ready");
});
postMessage(value);
close();
"#,
        ),
        (
            "parent.mjs",
            r#"
for (const name of ["idle", "timer", "listener", "onmessage"]) {
  const worker = new Worker(new URL("./" + name + ".mjs", import.meta.url), { type: "module" });
  worker.onerror = event => console.log(name + " error " + event.message);
  worker.onmessage = event => {
    if (event.data === "ready") setTimeout(() => worker.postMessage(name), 100);
    else console.log(name + " value " + event.data);
  };
}
"#,
        ),
    ] {
        fs::write(root.join(name), source).unwrap();
    }
    let mut child = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&root)
        .arg("parent.mjs")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut timed_out = false;
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            timed_out = true;
            let _ = child.kill();
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    let output = child.wait_with_output().unwrap();
    fs::remove_dir_all(&root).unwrap();
    assert!(!timed_out && output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    let lines = stdout.lines().collect::<Vec<_>>();
    assert_eq!(lines.len(), 4, "{stdout}");
    assert!(
        lines.iter().any(|line| {
            line.starts_with("idle error module evaluation still pending:")
                && line.ends_with("idle.mjs")
        }),
        "{stdout}"
    );
    for expected in [
        "timer value timer",
        "listener value listener",
        "onmessage value onmessage",
    ] {
        assert!(lines.contains(&expected), "{stdout}");
    }
}
