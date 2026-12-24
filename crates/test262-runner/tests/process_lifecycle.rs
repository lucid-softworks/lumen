use std::fs;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

struct Suite(PathBuf);

impl Suite {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "lumen test262 lifecycle {} {}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(dir.join("harness")).unwrap();
        fs::create_dir_all(dir.join("test")).unwrap();
        fs::write(dir.join("test/a-pass.js"), "1 + 1;").unwrap();
        fs::write(dir.join("test/b-hang.js"), "while (true) {}").unwrap();
        fs::write(dir.join("test/c-pass.js"), "2 + 2;").unwrap();
        Self(dir)
    }

    fn runner(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_test262-runner"));
        command
            .current_dir(&self.0)
            .env("TEST262", &self.0)
            .env("TMP", &self.0)
            .env("TEMP", &self.0)
            .env("TMPDIR", &self.0)
            .env("T262_WORKERS", "1")
            .env("T262_TIMEOUT_SECS", "3");
        command
    }
}

impl Drop for Suite {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// Tests must not leave a runaway worker/runner on the host even when an assertion fails.
struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_for_exit(process: &mut Child, timeout: Duration) {
    let until = Instant::now() + timeout;
    while process.try_wait().unwrap().is_none() {
        assert!(
            Instant::now() < until,
            "process did not exit before timeout"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn worker_launch_and_timeout_recover_the_rest_of_the_chunk() {
    let suite = Suite::new();
    let stdout = suite.0.join("stdout");
    let mut runner = Process(
        suite
            .runner()
            .args(["a-pass.js", "b-hang.js", "c-pass.js"])
            .stdout(fs::File::create(&stdout).unwrap())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    wait_for_exit(&mut runner.0, Duration::from_secs(30));
    assert!(runner.0.wait().unwrap().success());
    let report = fs::read_to_string(stdout).unwrap();
    assert!(report.contains("(2/3)"), "{report}");
    assert!(report.contains("timed out"), "{report}");
}

#[test]
fn worker_exits_when_its_parent_pipe_closes_during_a_test() {
    let suite = Suite::new();
    let paths = suite.0.join("paths");
    let out = suite.0.join("out");
    fs::write(
        &paths,
        format!(
            "{}\n{}\n",
            suite.0.join("test/a-pass.js").display(),
            suite.0.join("test/b-hang.js").display()
        ),
    )
    .unwrap();
    let mut worker = Process(
        suite
            .runner()
            .arg("--worker")
            .arg(&suite.0)
            .arg(paths)
            .arg(&out)
            .args(["0", "2"])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let until = Instant::now() + Duration::from_secs(10);
    // The first flushed result proves the worker entered the chunk before interrupting it.
    loop {
        assert!(
            worker.0.try_wait().unwrap().is_none(),
            "worker exited early"
        );
        if let Ok(text) = fs::read_to_string(&out) {
            if text.starts_with("0\tP\t") {
                break;
            }
        }
        assert!(
            Instant::now() < until,
            "worker did not execute its first test"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(worker.0.stdin.take().is_some());
    wait_for_exit(&mut worker.0, Duration::from_secs(5));
    assert!(worker.0.wait().unwrap().success());
    assert_eq!(fs::read_to_string(out).unwrap().lines().count(), 1);
}
