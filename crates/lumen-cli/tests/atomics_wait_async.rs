use std::{fs, process::Command};

/// Runs `source` as a CommonJS script and as an ES module.
fn check(name: &str, source: &str, expected: &[&str]) {
    let root = std::env::temp_dir().join(format!("lumen-wait_async-{name}-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let outputs = ["main.cjs", "main.mjs"].map(|file| {
        fs::write(root.join(file), source).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
            .current_dir(&root)
            .arg(file)
            .output()
            .unwrap();
        (file, output)
    });
    fs::remove_dir_all(root).unwrap();
    for (file, output) in outputs {
        assert!(output.status.success(), "{file}: {output:?}");
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert_eq!(stdout.lines().collect::<Vec<_>>(), expected, "{file}");
    }
}

#[test]
fn a_notified_wait_resolves_before_the_next_task() {
    check(
        "notified",
        r#"
const a = new Int32Array(new SharedArrayBuffer(4));
const wait = Atomics.waitAsync(a, 0, 0, 5000);
console.log(wait.async, typeof wait.value.then);
wait.value.then((v) => console.log("result", v));
setTimeout(() => {
  console.log("woken", Atomics.notify(a, 0));
  Promise.resolve().then(() => console.log("microtask"));
  setImmediate(() => console.log("immediate"));
}, 10);
"#,
        &[
            "true function",
            "woken 1",
            "microtask",
            "result ok",
            "immediate",
        ],
    );
}

#[test]
fn notified_waits_resolve_in_the_order_they_were_notified() {
    check(
        "notify-order",
        r#"
const a = new Int32Array(new SharedArrayBuffer(8));
for (const i of [0, 1]) {
  Atomics.waitAsync(a, i, 0).value.then(() => console.log(i));
}
Atomics.notify(a, 1);
Atomics.notify(a, 0);
setTimeout(() => {}, 50);
"#,
        &["1", "0"],
    );
}

#[test]
fn waits_that_time_out_resolve_by_deadline_after_the_notified_ones() {
    check(
        "timeout-order",
        r#"
const a = new Int32Array(new SharedArrayBuffer(12));
for (const [i, timeout] of [[0, 20], [1, 10], [2, 5000]]) {
  Atomics.waitAsync(a, i, 0, timeout).value.then((v) => console.log(i, v));
}
const end = Date.now() + 40;
while (Date.now() < end);
Atomics.notify(a, 2);
setTimeout(() => {}, 50);
"#,
        &["2 ok", "1 timed-out", "0 timed-out"],
    );
}

#[test]
fn a_wait_times_out_while_the_loop_runs() {
    check(
        "timed-out",
        r#"
const a = new Int32Array(new SharedArrayBuffer(4));
Atomics.waitAsync(a, 0, 0, 20).value.then((v) => console.log("result", v));
setTimeout(() => console.log("woken", Atomics.notify(a, 0)), 1000);
"#,
        &["result timed-out", "woken 0"],
    );
}

#[test]
fn a_pending_wait_does_not_keep_the_process_alive() {
    check(
        "pending",
        r#"
const a = new Int32Array(new SharedArrayBuffer(4));
for (const timeout of [undefined, 1e300]) {
  Atomics.waitAsync(a, 0, 0, timeout).value.then((v) => console.log("never", v));
}
console.log("end");
"#,
        &["end"],
    );
}
