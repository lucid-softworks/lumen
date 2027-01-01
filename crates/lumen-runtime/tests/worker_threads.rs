use std::cell::RefCell;
use std::io::Write;
use std::rc::Rc;

use lumen_runtime::{Completion, ConsoleOut, Runtime};

#[derive(Clone, Default)]
struct Captured(Rc<RefCell<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Captured {
    fn lines(&self) -> Vec<String> {
        String::from_utf8(self.0.borrow().clone())
            .expect("utf8 console output")
            .lines()
            .map(str::to_string)
            .collect()
    }
}

#[test]
fn worker_threads_exchange_structured_messages() {
    let mut runtime = Runtime::new();
    let out = Captured::default();
    runtime.engine().ctx().op_state().put(ConsoleOut {
        out: Box::new(out.clone()),
        err: Box::new(Captured::default()),
    });

    let source = r#"
        const { Worker } = require("node:worker_threads");
        const worker = new Worker(`
            const { parentPort, workerData, isMainThread, threadId } = require("node:worker_threads");
            parentPort.on("message", message => {
                parentPort.postMessage({
                    answer: message.value + workerData.offset,
                    worker: !isMainThread && threadId > 0,
                });
                parentPort.close();
            });
        `, { eval: true, workerData: { offset: 2 } });
        worker.on("online", () => worker.postMessage({ value: 40 }));
        worker.on("message", message => console.log("message", JSON.stringify(message)));
        worker.on("exit", code => console.log("exit", code));
    "#;
    match runtime.eval(source).expect("source parses") {
        Completion::Value(_) => {}
        Completion::Throw { name, message } => panic!("uncaught {name}: {message}"),
    }

    assert_eq!(
        out.lines(),
        ["message {\"answer\":42,\"worker\":true}", "exit 0"]
    );
}

fn run_script(source: &str) -> Vec<String> {
    let mut runtime = Runtime::new();
    let out = Captured::default();
    runtime.engine().ctx().op_state().put(ConsoleOut {
        out: Box::new(out.clone()),
        err: Box::new(Captured::default()),
    });
    match runtime.eval(source).expect("source parses") {
        Completion::Value(_) => {}
        Completion::Throw { name, message } => panic!("uncaught {name}: {message}"),
    }
    out.lines()
}

#[test]
fn worker_data_shares_memory_and_preserves_view_identity() {
    let lines = run_script(
        r#"
        const { Worker } = require("node:worker_threads");
        const buffer = new SharedArrayBuffer(16);
        const view = new Int32Array(buffer, 4, 2);
        Atomics.store(view, 1, 41);
        const worker = new Worker(`
            const { workerData, parentPort } = require("node:worker_threads");
            const { view, buffer, alias } = workerData;
            if (view !== alias || view.buffer !== buffer || !(buffer instanceof SharedArrayBuffer))
                throw Error("lost identity");
            if (view.byteOffset !== 4 || view.length !== 2) throw Error("wrong view");
            parentPort.postMessage(Atomics.add(view, 1, 1));
        `, { eval: true, workerData: { view, buffer, alias: view } });
        worker.on("error", e => console.log(String(e)));
        worker.on("message", old => console.log(old, Atomics.load(view, 1)));
        "#,
    );
    assert_eq!(lines, ["41 42"]);
}

#[test]
fn shared_memory_round_trips_while_array_buffers_are_copied() {
    let lines = run_script(
        r#"
        const { Worker } = require("node:worker_threads");
        const worker = new Worker(`
            const { parentPort } = require("node:worker_threads");
            parentPort.once("message", ({ shared, copy }) => {
                shared[0] = 11;
                copy[0] = 12;
                parentPort.postMessage({ shared, copy });
            });
        `, { eval: true });
        const shared = new Uint8Array(new SharedArrayBuffer(8));
        const copy = new Uint8Array(8);
        worker.on("error", e => console.log(String(e)));
        worker.on("message", reply => {
            console.log(shared[0], copy[0], reply.copy[0]);
            reply.shared[1] = 13;
            console.log(shared[1], reply.shared.buffer === shared.buffer);
        });
        worker.postMessage({ shared, copy });
        "#,
    );
    assert_eq!(lines, ["11 0 12", "13 false"]);
}

#[test]
fn worker_terminate_stops_busy_js_loop() {
    let lines = run_script(
        r#"
        const { Worker } = require("node:worker_threads");
        const w = new Worker(`
            const { parentPort } = require("node:worker_threads");
            parentPort.postMessage("ready");
            const end = Date.now() + 5000;
            while (Date.now() < end) {}
            parentPort.postMessage("reached-end");
        `, { eval: true });
        w.on("error", e => console.log("error", String(e)));
        w.on("exit", code => console.log("exit", code));
        w.on("message", msg => {
            if (msg === "ready") {
                setTimeout(async () => {
                    const start = performance.now();
                    const code = await w.terminate();
                    const elapsed = performance.now() - start;
                    console.log("terminated", code, elapsed < 500);
                }, 30);
            } else {
                console.log("unexpected", msg);
            }
        });
    "#,
    );
    assert_eq!(lines, ["exit 1", "terminated 1 true"]);
}

#[test]
fn worker_terminate_stops_busy_wasm_loop() {
    let lines = run_script(
        r#"
        const { Worker } = require("node:worker_threads");
        const w = new Worker(`
            const { parentPort } = require("node:worker_threads");
            const bytes = new Uint8Array([
                0,97,115,109,1,0,0,0,1,5,1,96,1,127,0,3,2,1,0,
                7,8,1,4,115,112,105,110,0,0,10,16,1,14,0,3,64,
                32,0,65,1,107,34,0,13,0,11,11
            ]);
            const instance = new WebAssembly.Instance(new WebAssembly.Module(bytes));
            parentPort.postMessage("ready");
            instance.exports.spin(1000000000);
            parentPort.postMessage("reached-end");
        `, { eval: true });
        w.on("error", e => console.log("error", String(e)));
        w.on("exit", code => console.log("exit", code));
        w.on("message", msg => {
            if (msg === "ready") {
                setTimeout(async () => {
                    const start = performance.now();
                    const code = await w.terminate();
                    const elapsed = performance.now() - start;
                    console.log("terminated", code, elapsed < 500);
                }, 30);
            } else {
                console.log("unexpected", msg);
            }
        });
    "#,
    );
    assert_eq!(lines, ["exit 1", "terminated 1 true"]);
}

#[test]
fn worker_terminate_bypasses_try_catch_finally() {
    let lines = run_script(
        r#"
        const { Worker } = require("node:worker_threads");
        const w = new Worker(`
            const { parentPort } = require("node:worker_threads");
            parentPort.postMessage("ready");
            try {
                while (true) {}
            } catch (e) {
                parentPort.postMessage("caught");
            } finally {
                parentPort.postMessage("finally");
            }
            parentPort.postMessage("after");
        `, { eval: true });
        w.on("error", e => console.log("error", String(e)));
        w.on("exit", code => console.log("exit", code));
        w.on("message", msg => {
            if (msg === "ready") {
                setTimeout(async () => {
                    const code = await w.terminate();
                    console.log("terminated", code);
                }, 30);
            } else {
                console.log("unexpected", msg);
            }
        });
    "#,
    );
    assert_eq!(lines, ["exit 1", "terminated 1"]);
}

#[test]
fn worker_terminate_stops_jit_hot_numeric_loop() {
    let lines = run_script(
        r#"
        const { Worker } = require("node:worker_threads");
        const w = new Worker(`
            const { parentPort } = require("node:worker_threads");
            function spin(n) {
                let s = 0;
                for (let i = 0; i < n; i++) s += i;
                return s;
            }
            // Warm up so JIT compiles the function with its numeric loop fast path.
            spin(1000);
            parentPort.postMessage("ready");
            spin(1e12);
            parentPort.postMessage("reached-end");
        `, { eval: true });
        w.on("error", e => console.log("error", String(e)));
        w.on("exit", code => console.log("exit", code));
        w.on("message", msg => {
            if (msg === "ready") {
                setTimeout(async () => {
                    const start = performance.now();
                    const code = await w.terminate();
                    const elapsed = performance.now() - start;
                    console.log("terminated", code, elapsed < 500);
                }, 30);
            } else {
                console.log("unexpected", msg);
            }
        });
    "#,
    );
    assert_eq!(lines, ["exit 1", "terminated 1 true"]);
}

#[test]
fn worker_terminate_double_call_and_process_exit_and_uncaught_error() {
    let lines = run_script(
        r#"
        const { Worker } = require("node:worker_threads");
        // 1. Double terminate() both resolve with exit code 1.
        const w1 = new Worker(`
            const { parentPort } = require("node:worker_threads");
            parentPort.postMessage("ready");
            while (true) {}
        `, { eval: true });
        w1.on("error", e => console.log("w1-error", String(e)));
        w1.on("message", () => {
            setTimeout(async () => {
                const [c1, c2] = await Promise.all([w1.terminate(), w1.terminate()]);
                console.log("double", c1, c2);
            }, 20);
        });

        // 2. process.exit(42) stops synchronously and preserves exit code 42.
        const w2 = new Worker(`
            const { parentPort } = require("node:worker_threads");
            process.exit(42);
            parentPort.postMessage("after-exit");
        `, { eval: true });
        w2.on("error", e => console.log("w2-error", String(e)));
        w2.on("message", m => console.log("w2-msg", m));
        w2.on("exit", code => console.log("w2-exit", code));

        // 3. Normal uncaught exception still emits 'error' then 'exit' 1.
        const w3 = new Worker(`throw new Error("boom");`, { eval: true });
        w3.on("error", e => console.log("w3-error", e.message));
        w3.on("exit", code => console.log("w3-exit", code));
    "#,
    );
    assert!(lines.contains(&"double 1 1".to_string()), "lines={lines:?}");
    assert!(lines.contains(&"w2-exit 42".to_string()), "lines={lines:?}");
    assert!(
        !lines
            .iter()
            .any(|l| l.starts_with("w2-msg") || l.starts_with("w2-error")),
        "lines={lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("w3-error ") && l.contains("boom")),
        "lines={lines:?}"
    );
    assert!(lines.contains(&"w3-exit 1".to_string()), "lines={lines:?}");
    assert!(
        !lines.iter().any(|l| l.starts_with("w1-error")),
        "lines={lines:?}"
    );
}

#[test]
fn web_worker_terminate_stops_busy_js_loop() {
    let dir = std::env::temp_dir().join(format!("lumen-web-worker-term-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("busy.js");
    std::fs::write(
        &script,
        r#"
        postMessage("ready");
        const end = Date.now() + 5000;
        while (Date.now() < end) {}
        postMessage("reached-end");
    "#,
    )
    .unwrap();

    let source = format!(
        r#"
        const w = new Worker({path:?});
        w.onerror = e => console.log("error", e.message);
        w.onmessage = e => {{
            if (e.data === "ready") {{
                setTimeout(() => {{
                    w.terminate();
                    console.log("terminated");
                }}, 30);
            }} else {{
                console.log("unexpected", e.data);
            }}
        }};
    "#,
        path = script.to_string_lossy()
    );
    let lines = run_script(&source);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(lines, ["terminated"]);
}

#[test]
fn worker_terminate_stops_jit_hot_array_loop() {
    let lines = run_script(
        r#"
        const { Worker } = require("node:worker_threads");
        const w = new Worker(`
            const { parentPort } = require("node:worker_threads");
            function sumArray(arr, n) {
                let s = 0;
                for (let i = 0; i < n; i++) s += arr[i & 15];
                return s;
            }
            const arr = Array.from({ length: 16 }, (_, i) => i + 1);
            const warm = sumArray(arr, 1024);
            parentPort.postMessage("ready:" + warm);
            sumArray(arr, 1e12);
            parentPort.postMessage("reached-end");
        `, { eval: true });
        w.on("error", e => console.log("error", String(e)));
        w.on("exit", code => console.log("exit", code));
        w.on("message", msg => {
            if (typeof msg === "string" && msg.startsWith("ready:")) {
                console.log(msg);
                setTimeout(async () => {
                    const start = performance.now();
                    const code = await w.terminate();
                    const elapsed = performance.now() - start;
                    console.log("terminated", code, elapsed < 500);
                }, 30);
            } else {
                console.log("unexpected", msg);
            }
        });
    "#,
    );
    // 1024 / 16 = 64 repetitions of sum(1..=16) = 136 => 8704
    assert_eq!(lines, ["ready:8704", "exit 1", "terminated 1 true"]);
}

#[test]
#[ignore]
fn jit_self_jumping_infinite_loop_child() {
    let lines = run_script(
        r#"
        const { Worker } = require("node:worker_threads");
        const w = new Worker(`
            const { parentPort } = require("node:worker_threads");
            function spin(run) {
                if (run) for (;;);
            }
            // Warm past the default JIT tier-up threshold so spin() is compiled natively.
            for (let i = 0; i < 200; i++) spin(false);
            parentPort.postMessage("ready");
            spin(true);
            parentPort.postMessage("reached-end");
        `, { eval: true });
        w.on("error", e => console.log("error", String(e)));
        w.on("exit", code => console.log("exit", code));
        w.on("message", msg => {
            if (msg === "ready") {
                setTimeout(async () => {
                    const start = performance.now();
                    const code = await w.terminate();
                    const elapsed = performance.now() - start;
                    console.log("terminated", code, elapsed < 500);
                }, 30);
            } else {
                console.log("unexpected", msg);
            }
        });
    "#,
    );
    assert_eq!(lines, ["exit 1", "terminated 1 true"]);
}

#[test]
fn worker_terminate_stops_jit_self_jumping_infinite_loop() {
    // Force JIT tier in an isolated subprocess with a hard 5s kill timeout so a regression
    // cannot hang CI.
    let exe = std::env::current_exe().expect("test binary path");
    let mut child = std::process::Command::new(exe)
        .args([
            "--exact",
            "jit_self_jumping_infinite_loop_child",
            "--ignored",
            "--nocapture",
        ])
        .env("LUMEN_TIER", "jit")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn subprocess");

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let status = loop {
        if let Some(status) = child.try_wait().expect("poll child") {
            break status;
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("JIT self-jumping infinite loop subprocess did not terminate within 5s");
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    let output = child.wait_with_output().expect("collect child output");
    assert!(
        status.success(),
        "subprocess failed ({status}):\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn web_worker_close_finishes_current_turn_and_cancels_timers() {
    let dir = std::env::temp_dir().join(format!("lumen-web-worker-close-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("close.js");
    std::fs::write(
        &script,
        r#"
        setTimeout(() => postMessage("timer"), 0);
        close();
        postMessage("finished");
    "#,
    )
    .unwrap();

    let source = format!(
        r#"
        const w = new Worker({path:?});
        w.onerror = e => console.log("error", e.message);
        w.onmessage = e => console.log("msg", e.data);
    "#,
        path = script.to_string_lossy()
    );
    let lines = run_script(&source);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(lines, ["msg finished"]);
}

#[test]
fn transferred_port_preserves_aliases_and_queued_messages() {
    let lines = run_script(
        r#"
        const { Worker, MessageChannel } = require("node:worker_threads");
        const { port1, port2 } = new MessageChannel();
        const worker = new Worker(`
            const { parentPort, MessagePort, receiveMessageOnPort } = require("node:worker_threads");
            parentPort.once("message", ({ port, aliases }) => {
                if (!(port instanceof MessagePort) || aliases.get(port) !== port) throw Error("identity");
                port.postMessage(receiveMessageOnPort(port).message + 1);
                port.on("message", n => {
                    port.postMessage(n + 1);
                    if (n === 2) port.close();
                });
            });
        `, { eval: true });
        worker.on("error", e => console.log(String(e)));
        port1.on("message", n => console.log("reply", n));
        port1.on("close", () => console.log("closed"));
        port1.postMessage(1);
        worker.postMessage({ port: port2, aliases: new Map([[port2, port2]]) }, [port2]);
        port2.postMessage("detached");
        port1.postMessage(2);
        "#,
    );
    assert_eq!(lines, ["reply 2", "reply 3", "closed"]);
}

#[test]
fn worker_data_and_parent_port_transfer_in_opposite_directions() {
    let lines = run_script(
        r#"
        const { Worker, MessageChannel } = require("node:worker_threads");
        const { port1, port2 } = new MessageChannel();
        const worker = new Worker(`
            const { workerData, parentPort, MessageChannel } = require("node:worker_threads");
            const channel = new MessageChannel();
            channel.port1.on("message", value => {
                workerData.postMessage(value);
                channel.port1.close();
                workerData.close();
            });
            parentPort.postMessage(channel.port2, { transfer: [channel.port2] });
        `, { eval: true, workerData: port2, transferList: [port2] });
        worker.on("error", e => console.log(String(e)));
        worker.on("message", port => port.postMessage("round trip"));
        port1.on("message", value => console.log(value));
        "#,
    );
    assert_eq!(lines, ["round trip"]);
}

#[test]
fn rejected_worker_messages_do_not_detach_ports() {
    let lines = run_script(
        r#"
        const { Worker, MessageChannel, receiveMessageOnPort } = require("node:worker_threads");
        const worker = new Worker("0", { eval: true });
        const { port1, port2 } = new MessageChannel();
        for (const send of [
            () => worker.postMessage(port1),
            () => worker.postMessage(port1, [port1, port1]),
            () => worker.postMessage([port1, () => {}], [port1]),
        ]) {
            try { send(); } catch (e) { console.log(e.name); }
        }
        port2.postMessage("still attached");
        console.log(receiveMessageOnPort(port1).message);
        "#,
    );
    assert_eq!(
        lines,
        [
            "DataCloneError",
            "DataCloneError",
            "DataCloneError",
            "still attached"
        ]
    );
}

#[test]
fn a_transferred_port_can_carry_another_port() {
    let lines = run_script(
        r#"
        const { Worker, MessageChannel } = require("node:worker_threads");
        const control = new MessageChannel();
        const data = new MessageChannel();
        const worker = new Worker(`
            const { workerData } = require("node:worker_threads");
            workerData.on("message", ({ reply }) => {
                reply.postMessage("ready");
                reply.close();
                workerData.close();
            });
        `, { eval: true, workerData: control.port2, transferList: [control.port2] });
        worker.on("error", e => console.log(String(e)));
        data.port1.on("message", value => console.log(value));
        control.port1.postMessage({ reply: data.port2 }, [data.port2]);
        "#,
    );
    assert_eq!(lines, ["ready"]);
}

#[test]
fn worker_views_track_shared_buffer_growth_after_startup() {
    let lines = run_script(
        r#"
        const { Worker } = require("node:worker_threads");
        const buffer = new SharedArrayBuffer(4, { maxByteLength: 8 });
        const worker = new Worker(`
            const { workerData: buffer, parentPort } = require("node:worker_threads");
            const view = new Uint8Array(buffer);
            const fixed = new Uint8Array(buffer, 0, 4);
            const data = new DataView(buffer);
            parentPort.once("message", () => {
                parentPort.postMessage([buffer.byteLength, view.length, view[4]].join(","));
                let rejected = false;
                try { buffer.grow(6); } catch (e) { rejected = e instanceof RangeError; }
                view[5] = 42;
                parentPort.postMessage([fixed.length, data.byteLength, data.getUint8(5),
                    new Uint8Array(buffer, 4).length, Atomics.load(view, 5), rejected].join(","));
            });
            parentPort.postMessage("ready");
        `, { eval: true, workerData: buffer });
        worker.on("error", e => console.log(String(e)));
        worker.on("message", message => {
            if (message === "ready") {
                buffer.grow(8);
                new Uint8Array(buffer)[4] = 99;
                worker.postMessage("grown");
            } else {
                console.log(message);
            }
        });
        "#,
    );
    assert_eq!(lines, ["8,8,99", "4,8,42,4,42,true"]);
}

#[test]
fn port_queues_reflect_getters_after_the_port_in_worker_data() {
    let lines = run_script(
        r#"
        const { Worker, MessageChannel, receiveMessageOnPort } = require("node:worker_threads");
        const a = new MessageChannel(), b = new MessageChannel();
        a.port1.postMessage("before");
        b.port1.postMessage("drained");
        const worker = new Worker(`
            const { workerData, receiveMessageOnPort, parentPort } = require("node:worker_threads");
            const take = p => receiveMessageOnPort(p)?.message;
            const { added, removed } = workerData;
            parentPort.postMessage([take(added), take(added), take(added), take(removed)]);
            added.close();
            removed.close();
        `, {
            eval: true,
            workerData: {
                added: a.port2, removed: b.port2,
                get trigger() {
                    a.port1.postMessage("during");
                    return receiveMessageOnPort(b.port2).message;
                }
            },
            transferList: [b.port2, a.port2]
        });
        worker.on("message", values => console.log(JSON.stringify(values)));
        "#,
    );
    assert_eq!(lines, [r#"["before","during",null,null]"#]);
}
