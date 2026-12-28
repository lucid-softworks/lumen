use std::process::{Command, Output};

fn run(src: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args(["-e", src])
        .output()
        .unwrap()
}

#[test]
fn monitor_observes_the_original_error_without_preventing_exit() {
    let output = run(r#"
        const reason = new Error("boom");
        process.on("uncaughtExceptionMonitor", (error, origin) =>
          console.log("monitor", origin, error === reason));
        process.on("exit", code => console.log("exit", code, process.exitCode));
        process.exitCode = 42;
        setTimeout(() => console.log("late"), 0);
        Promise.reject(reason);
    "#);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(
        output.stdout,
        b"monitor unhandledRejection true\nexit 1 1\n"
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("boom"));
}

#[test]
fn installed_rejection_or_exception_handlers_prevent_fatal_exit() {
    let handled = run(r#"
        const reason = new Error("handled");
        let rejected;
        process.on("unhandledRejection", (e, p) => {
          console.log("handled", e === reason, p === rejected);
          process.nextTick(() => console.log("listener tick"));
        });
        process.on("uncaughtExceptionMonitor", () => console.log("unexpected monitor"));
        rejected = Promise.reject(reason);
        Promise.reject(new Error("caught")).catch(() => {});
    "#);
    assert!(handled.status.success(), "{handled:?}");
    assert_eq!(handled.stdout, b"handled true true\nlistener tick\n");
    assert!(handled.stderr.is_empty(), "{handled:?}");

    let caught = run(r#"
        process.on("uncaughtExceptionMonitor", (e, origin) => console.log("monitor", origin));
        process.on("uncaughtException", (e, origin) => console.log("caught", e.code, origin));
        Promise.reject("reason");
        setTimeout(() => console.log("continued"), 0);
    "#);
    assert!(caught.status.success(), "{caught:?}");
    assert_eq!(caught.stdout,
        b"monitor unhandledRejection\ncaught ERR_UNHANDLED_REJECTION unhandledRejection\ncontinued\n");
    assert!(caught.stderr.is_empty(), "{caught:?}");
}

#[test]
fn same_turn_ticks_can_attach_a_handler_before_escalation() {
    let output = run(r#"
        const p = Promise.reject(new Error("before tick"));
        process.nextTick(() => process.nextTick(() => p.catch(e => console.log(e.message))));
    "#);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"before tick\n");
    assert!(output.stderr.is_empty(), "{output:?}");
}

#[test]
fn thrown_rejection_listener_uses_uncaught_exception_handlers() {
    let output = run(r#"
        const failure = new Error("listener");
        process.on("uncaughtExceptionMonitor", (e, origin) =>
            console.log("monitor", e === failure, e.message, origin));
        process.on("uncaughtException", (e, origin) =>
            console.log("caught", e === failure, e.message, origin));
        process.on("unhandledRejection", () => { throw failure; });
        Promise.reject(new Error("original"));
        setTimeout(() => console.log("continued"), 0);
    "#);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        output.stdout,
        b"monitor true listener uncaughtException\ncaught true listener uncaughtException\ncontinued\n"
    );
    assert!(output.stderr.is_empty(), "{output:?}");
}

#[test]
fn monitor_only_does_not_handle_a_thrown_rejection_listener() {
    let output = run(r#"
        process.on("uncaughtExceptionMonitor", (value, origin) =>
            console.log("monitor", value, origin));
        process.on("unhandledRejection", () => { throw true; });
        Promise.reject(new Error("original"));
        setTimeout(() => console.log("late"), 0);
    "#);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(output.stdout, b"monitor true uncaughtException\n");
    assert!(String::from_utf8_lossy(&output.stderr).contains("true"));
}

#[test]
fn exception_handler_failures_are_not_redispatched() {
    let output = run(r#"
        process.on("uncaughtExceptionMonitor", (e, origin) => console.log("monitor", e.message, origin));
        process.on("uncaughtException", (e, origin) => {
            console.log("caught", e.message, origin);
            throw new Error("exception handler failed");
        });
        process.on("unhandledRejection", () => { throw new Error("listener"); });
        Promise.reject(new Error("original"));
        setTimeout(() => console.log("late"), 0);
    "#);
    assert!(!output.status.success(), "{output:?}");
    assert_eq!(
        output.stdout,
        b"monitor listener uncaughtException\ncaught listener uncaughtException\n"
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("exception handler failed"));
}

#[test]
fn rejection_error_brand_does_not_call_custom_error_methods() {
    let output = run(r#"
        const reason = new TypeError("original");
        let calls = 0;
        Object.defineProperty(Error, Symbol.hasInstance, {
            value() { calls++; return false; },
        });
        Error.isError = () => { calls++; return false; };
        process.on("uncaughtExceptionMonitor", (e, origin) =>
            console.log(e === reason, e.code ?? "original", origin, calls));
        process.on("uncaughtException", () => {});
        Promise.reject(reason);
        setTimeout(() => Promise.reject("reason"), 0);
    "#);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        output.stdout,
        b"true original unhandledRejection 0\nfalse ERR_UNHANDLED_REJECTION unhandledRejection 0\n"
    );
    assert!(output.stderr.is_empty(), "{output:?}");
}

#[test]
fn primitive_rejection_uses_intrinsic_string() {
    let output = run(r#"
        process.on("uncaughtExceptionMonitor", (e, origin) => console.log(e.code, origin));
        process.on("uncaughtException", () => {});
        globalThis.String = () => { throw Error("replaced String"); };
        Promise.reject(42);
    "#);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        output.stdout,
        b"ERR_UNHANDLED_REJECTION unhandledRejection\n"
    );
}

#[test]
fn tcp_listener_exception_stops_the_cli_before_later_timers() {
    let output = run(r#"
        const net = require("node:net");
        const server = net.createServer();
        server.listen(0, "127.0.0.1", () => {
            const port = server.address().port;
            server.close(() => {
                const client = net.connect(port, "127.0.0.1");
                client.on("error", e => {
                    console.log("listener", e.code);
                    throw Error("stop");
                });
                client.on("close", () => console.log("close"));
                setTimeout(() => console.log("late"), 100);
            });
        });
    "#);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    // Either socket error can reach the listener. No close or timer output may follow.
    assert!(
        output.stdout == b"listener ECONNREFUSED\n" || output.stdout == b"listener ECONNRESET\n",
        "{output:?}"
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("Uncaught Error: stop"));
}

#[test]
fn handled_microtask_exception_allows_timers_to_run() {
    let output = run(r#"
        process.on("uncaughtExceptionMonitor", (_, origin) => console.log(origin));
        process.on("uncaughtException", e => console.log(e.message));
        queueMicrotask(() => { throw Error("handled"); });
        setTimeout(() => console.log("continued"), 0);
    "#);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"uncaughtException\nhandled\ncontinued\n");
}
