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

// Exercise the signed executable independently of the watchdog. Only this
// fixed, trusted input is run with stderr captured for startup diagnostics.
#[cfg(target_os = "macos")]
#[test]
fn signed_worker_returns_a_value() {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let limits = Limits::default();
    let mut child = Command::new(worker())
        .args([
            limits.cpu_seconds.to_string(),
            limits.address_space_bytes.to_string(),
        ])
        .env_clear()
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let sent = child
        .stdin
        .take()
        .unwrap()
        .write_all(&[3, 0, 0, 0, b'1', b'+', b'1']);
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success() && output.stdout == [2, 1, 0, 0, 0, b'2'],
        "signed worker exited with {}, stdout {:?}, stderr {}",
        output.status,
        output.stdout,
        String::from_utf8_lossy(&output.stderr)
    );
    sent.unwrap();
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

#[test]
fn callback_names_and_payloads_use_unicode_scalars() {
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let limits = Limits::default();
    let mut sandbox = Sandbox::new(worker(), limits);
    sandbox.expose("\u{10f800}", move |s| {
        counter.fetch_add(1, Ordering::Relaxed);
        assert_eq!(s, "\u{10f800}");
        Ok(s.to_owned())
    });
    for script in [
        r#"hostCall("\ud800", "bad")"#,
        r#"hostCall("\u{10f800}", "\udfff")"#,
        r#"hostCall("\u{10f801}", "bad")"#,
    ] {
        assert!(matches!(
            sandbox.eval(script, limits),
            Err(Error::JavaScript(_))
        ));
        assert_eq!(calls.load(Ordering::Relaxed), 0);
    }
    let result = sandbox
        .eval(
            r#"hostCall("\u{10f800}", "\u{10f800}").codePointAt(0)"#,
            limits,
        )
        .unwrap();
    assert_eq!(result, 0x10f800_u32.to_string());
    assert_eq!(
        sandbox.eval(r#""\u{10f800}""#, limits).unwrap(),
        "\u{10f800}"
    );
    assert!(
        matches!(sandbox.eval(r#""\ud800""#, limits), Err(Error::JavaScript(s)) if s.contains("ill-formed Unicode"))
    );
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

#[test]
fn callback_can_finish_after_worker_deadline_but_cannot_resume_script() {
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let limits = Limits {
        wall_time: Duration::from_millis(500),
        ..Limits::default()
    };
    let mut sandbox = Sandbox::new(worker(), limits);
    sandbox.expose("slow", move |_| {
        std::thread::sleep(Duration::from_millis(600));
        counter.fetch_add(1, Ordering::Relaxed);
        Ok(String::new())
    });
    assert!(matches!(
        sandbox.eval("hostCall('slow', ''); hostCall('slow', '')", limits),
        Err(Error::Timeout)
    ));
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

#[test]
fn interpreter_recursion_throws_catchable_range_errors() {
    let limits = Limits::default();
    let sandbox = Sandbox::new(worker(), limits);
    for source in [
        "function f() { return f() + 1 } try { f() } catch (e) { e.name }",
        "let o = { get x() { return this.x; } }; try { o.x } catch (e) { e.name }",
        "let o = {}; for (let i=0; i<10000; ++i) o = new Proxy(o, {}); try { o.x } catch (e) { e.name }",
    ] {
        assert_eq!(sandbox.eval(source, limits).unwrap(), "RangeError", "{source}");
    }
}

#[test]
fn bound_function_dispatch_checks_the_native_stack() {
    let limits = Limits::default();
    let sandbox = Sandbox::new(worker(), limits);
    // Reset the name to avoid quadratic storage for repeated "bound " prefixes.
    for operation in ["f()", "new f()", "({}) instanceof f"] {
        let source = format!(
            r#"
            let f = function() {{}};
            for (let i = 0; i < 2000; ++i) {{
                f = f.bind(null);
                Object.defineProperty(f, "name", {{value: ""}});
            }}
            try {{ {operation}; "ok" }} catch (e) {{ e.name }}
        "#
        );
        let result = sandbox.eval(&source, limits).unwrap();
        assert!(
            matches!(result.as_str(), "ok" | "RangeError"),
            "{operation}: {result}"
        );
    }
}

#[test]
fn worker_has_no_unrestricted_realm_or_test_harness() {
    let limits = Limits::default();
    assert_eq!(
        Sandbox::new(worker(), limits)
            .eval("[typeof $262, typeof ShadowRealm].join(',')", limits)
            .unwrap(),
        "undefined,undefined"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn linux_coroutines_and_timed_waits_work_without_threads() {
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let limits = Limits::default();
    let mut sandbox = Sandbox::new(worker(), limits);
    sandbox.expose("done", move |s| {
        assert_eq!(s, "ok");
        counter.fetch_add(1, Ordering::Relaxed);
        Ok(String::new())
    });
    assert_eq!(sandbox.eval("function* g() { yield 1; yield 2; } let a = g(), b = g(); a.next().value + b.next().value + a.next().value", limits).unwrap(), "4");
    sandbox
        .eval(
            "(async () => { await 1; hostCall('done', 'ok') })()",
            limits,
        )
        .unwrap();
    sandbox.eval("Atomics.waitAsync(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 5).value.then(v => hostCall('done', v === 'timed-out' ? 'ok' : 'bad'))", limits).unwrap();
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    assert_eq!(sandbox.eval("function* g() { yield 1 } let keep = []; try { for (;;) keep.push(g()); } catch (e) { e.message }", limits).unwrap(), "could not allocate a coroutine stack");
}

#[cfg(windows)]
#[test]
fn large_source_and_callback_reply_survive_partial_pipe_writes() {
    let limits = Limits::default();
    let mut sandbox = Sandbox::new(worker(), limits);
    sandbox.expose("large", |_| Ok("x".repeat(1 << 20)));
    let source = format!("/*{}*/hostCall('large', '').length", " ".repeat(512 * 1024));
    assert_eq!(sandbox.eval(&source, limits).unwrap(), "1048576");
}
