#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use lumen_sandbox::{Error, Limits, Sandbox};
use std::time::Duration;

const WORKER: &str = env!("CARGO_BIN_EXE_lumen-sandbox");

#[test]
fn isolated_realms_and_script_errors() {
    let limits = Limits::default();
    let sandbox = Sandbox::new(WORKER, limits);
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
    let mut sandbox = Sandbox::new(WORKER, limits);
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
        let sandbox = Sandbox::new(WORKER, policy);
        assert!(matches!(
            sandbox.eval("for (;;) {}", request),
            Err(Error::Timeout)
        ));
    }
    assert_eq!(
        Sandbox::new(WORKER, limits).eval("6 * 7", limits).unwrap(),
        "42"
    );
}

#[test]
fn cpu_limit_stops_a_busy_worker_before_the_wall_deadline() {
    let limits = Limits {
        wall_time: Duration::from_secs(15),
        ..Limits::default()
    };
    let sandbox = Sandbox::new(WORKER, limits);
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
    let sandbox = Sandbox::new(WORKER, limits);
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
    let sandbox = Sandbox::new(WORKER, limits);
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
    let mut sandbox = Sandbox::new(WORKER, limits);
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
