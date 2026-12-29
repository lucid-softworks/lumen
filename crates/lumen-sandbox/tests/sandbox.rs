#![cfg(any(
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    target_os = "macos",
    all(windows, target_pointer_width = "64")
))]

use lumen_sandbox::{Error, Limits, Sandbox};
use std::time::Duration;

#[cfg(any(windows, target_os = "macos"))]
mod support;

fn worker() -> &'static std::path::Path {
    let binary = std::path::Path::new(env!("CARGO_BIN_EXE_lumen-sandbox"));
    #[cfg(any(windows, target_os = "macos"))]
    {
        static COPY: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
        COPY.get_or_init(|| support::stage(binary))
    }
    #[cfg(target_os = "linux")]
    binary
}

#[test]
fn isolated_realms_and_script_errors() {
    let limits = Limits::default();
    let sandbox = Sandbox::new(worker(), limits);
    assert_eq!(
        sandbox.eval("globalThis.secret = 42", limits).unwrap(),
        "42"
    );
    assert_eq!(
        sandbox
            .eval(
                "[typeof secret, typeof process, typeof require, typeof fetch].join(',')",
                limits
            )
            .unwrap(),
        "undefined,undefined,undefined,undefined"
    );
    assert!(
        matches!(sandbox.eval("let =", limits), Err(Error::JavaScript(s)) if s.starts_with("SyntaxError"))
    );
    assert!(
        matches!(sandbox.eval("throw new Error('oops')", limits), Err(Error::JavaScript(s)) if s.contains("oops"))
    );
}

#[test]
fn only_explicit_callbacks_are_available() {
    let limits = Limits::default();
    let mut sandbox = Sandbox::new(worker(), limits);
    sandbox.expose("echo", |s| Ok(format!("[{s}]")));
    sandbox.expose("fail", |_| Err("rejected".into()));
    assert_eq!(
        sandbox
            .eval(r#"hostCall("echo", hostCall("echo", "λ\n\0"))"#, limits)
            .unwrap(),
        "[[λ\n\0]]"
    );
    for (src, msg) in [
        ("hostCall('echo', {})", "TypeError"),
        ("hostCall('fail', '')", "rejected"),
        ("hostCall('__proto__', '')", "denied"),
    ] {
        assert!(matches!(sandbox.eval(src, limits), Err(Error::JavaScript(s)) if s.contains(msg)));
    }
}

#[test]
fn wall_deadline_uses_the_tighter_budget_and_reaps_the_worker() {
    let limits = Limits::default();
    let short = Limits {
        wall_time: Duration::from_millis(100),
        ..limits
    };
    for (policy, request) in [(limits, short), (short, limits)] {
        let sandbox = Sandbox::new(worker(), policy);
        assert!(matches!(
            sandbox.eval("for (;;) {}", request),
            Err(Error::Timeout)
        ));
    }
    assert_eq!(
        Sandbox::new(worker(), limits)
            .eval("6 * 7", limits)
            .unwrap(),
        "42"
    );
}

#[test]
fn cpu_limit_stops_a_busy_worker_before_the_wall_deadline() {
    let limits = Limits {
        wall_time: Duration::from_secs(15),
        ..Limits::default()
    };
    let sandbox = Sandbox::new(worker(), limits);
    assert!(matches!(
        sandbox.eval(
            "while (true) {}",
            Limits {
                cpu_seconds: 30,
                ..limits
            }
        ),
        Err(Error::Worker(_))
    ));
}

#[test]
fn address_space_limit_contains_allocation_failure() {
    let limits = Limits::default();
    let sandbox = Sandbox::new(worker(), limits);
    let script = "new ArrayBuffer(64 * 1024 * 1024).byteLength";
    let small = Limits {
        address_space_bytes: 48 * 1024 * 1024,
        ..limits
    };
    assert_eq!(sandbox.eval("1", small).unwrap(), "1");
    assert!(matches!(sandbox.eval(script, small), Err(Error::Worker(_))));
    assert_eq!(sandbox.eval(script, limits).unwrap(), "67108864");
}

#[test]
fn rejects_oversized_frames_and_zero_limits() {
    let limits = Limits::default();
    let sandbox = Sandbox::new(worker(), limits);
    assert!(matches!(
        sandbox.eval(&" ".repeat(1_048_577), limits),
        Err(Error::Worker(_))
    ));
    assert!(matches!(
        sandbox.eval("'x'.repeat(1048577)", limits),
        Err(Error::Worker(_))
    ));
    assert!(matches!(
        sandbox.eval(
            "1",
            Limits {
                cpu_seconds: 0,
                ..limits
            }
        ),
        Err(Error::Worker(_))
    ));
}

#[test]
fn host_call_budget_caps_callback_side_effects() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let limits = Limits::default();
    let mut sandbox = Sandbox::new(worker(), limits);
    sandbox.expose("count", move |_| {
        counter.fetch_add(1, Ordering::Relaxed);
        Ok(String::new())
    });
    assert!(matches!(
        sandbox.eval("for (;;) hostCall('count', '')", limits),
        Err(Error::Worker(_))
    ));
    assert_eq!(calls.load(Ordering::Relaxed), 1024);
}

#[cfg(any(windows, target_os = "macos"))]
#[test]
fn unprovisioned_worker_refuses_to_evaluate() {
    use std::io::Write;
    use std::process::{Command, Stdio};

    // Cargo's untouched binary has neither a macOS App Sandbox signature nor
    // a Windows AppContainer. Supply a valid frame so EOF cannot mask a failure.
    let mut child = Command::new(env!("CARGO_BIN_EXE_lumen-sandbox"))
        .args(["2", "134217728"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = child.stdin.take().unwrap().write_all(b"\x01\0\0\0x");
    let output = child.wait_with_output().unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
}
