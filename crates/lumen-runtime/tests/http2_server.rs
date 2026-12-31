use std::cell::RefCell;
use std::io::Write;
use std::process::Command;
use std::rc::Rc;

use lumen_runtime::{Completion, ConsoleOut, Runtime};

#[derive(Clone, Default)]
struct Captured(Rc<RefCell<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(buffer);
        Ok(buffer.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

// Both transports bind synchronously. Read the OS-assigned port before
// pumping the event loop so the client cannot race startup or port reuse.
fn start_server(runtime: &mut Runtime, source: &str) -> u16 {
    match runtime.engine().eval(source, false).expect("source parses") {
        Completion::Value(port) => port.parse().expect("server bound a port"),
        Completion::Throw { name, message } => panic!("uncaught {name}: {message}"),
    }
}

#[test]
fn invalid_response_status_leaves_the_stream_open_for_a_retry() {
    let mut runtime = Runtime::new();
    let source = r#"
        const assert = require("node:assert/strict");
        const { ServerHttp2Stream, Http2ServerResponse } = require("node:http2");
        for (const compat of [false, true]) {
          const sent = [];
          const session = {
            localSettings: { initialWindowSize: 65535 },
            _sendHeaders(id, fields) { sent.push(fields); },
          };
          const stream = new ServerHttp2Stream(session, 1, {});
          const res = new Http2ServerResponse(stream);
          const send = code => compat ? res.writeHead(code) : stream.respond({ ":status": code });
          for (const code of [-1, 100, 199, 600, "601"]) {
            assert.throws(() => send(code), {
              name: "RangeError",
              code: "ERR_HTTP2_STATUS_INVALID",
              message: "Invalid status code: " + code,
            });
            assert.strictEqual(res.headersSent, false);
            assert.strictEqual(stream.sentHeaders, undefined);
            assert.strictEqual(sent.length, 0);
          }
          const valid = compat ? 599 : 200;
          send(String(valid));
          assert.strictEqual(res.headersSent, true);
          assert.strictEqual(stream.sentHeaders[":status"], valid);
          assert.deepStrictEqual(sent, [[[":status", String(valid)]]]);
        }
    "#;
    match runtime.eval(source).expect("source parses") {
        Completion::Value(_) => {}
        Completion::Throw { name, message } => panic!("uncaught {name}: {message}"),
    }
}

#[test]
fn server_handles_multiplexed_node_requests() {
    if Command::new("node").arg("--version").output().is_err() {
        return;
    }
    let mut runtime = Runtime::new();
    let out = Captured::default();
    runtime.engine().ctx().op_state().put(ConsoleOut {
        out: Box::new(out.clone()),
        err: Box::new(Captured::default()),
    });
    let source = r#"
        const http2 = require("node:http2");
        let requests = 0, streams = 0;
        const server = http2.createServer((request, response) => {
          let body = "";
          request.on("data", chunk => body += chunk);
          request.on("end", () => {
            response.setHeader("x-lumen", "yes");
            response.end(request.url + ":" + body.toUpperCase());
            if (++requests === 2) server.close();
          });
        });
        server.on("stream", stream => {
          if (stream.state.localWindowSize !== 65535) throw Error("initial window");
          let remaining = 65535;
          stream.on("data", chunk => {
            remaining -= chunk.length;
            if (stream.state.localWindowSize !== remaining) throw Error("stale window");
          });
          stream.on("end", () => {
            if (remaining !== 65535) console.log("window", stream.state.localWindowSize);
          });
          if (++streams === 2) console.log("streams", streams);
        });
        server.listen(0, "127.0.0.1");
        server.address().port;
    "#;
    let port = start_server(&mut runtime, source);
    let client = std::thread::spawn(move || {
        let source = format!(
            r#"
          const http2 = require("node:http2");
          const client = http2.connect("http://127.0.0.1:{port}");
          let complete = 0;
          for (const [path, body] of [["/one", ""], ["/two", "payload"]]) {{
            const request = client.request({{ ":method": body ? "POST" : "GET", ":path": path }});
            let response = "";
            request.on("data", chunk => response += chunk);
            request.on("end", () => {{ console.log(path, response); if (++complete === 2) client.close(); }});
            if (body) request.end(body);
          }}
        "#
        );
        Command::new("node").args(["-e", &source]).output().unwrap()
    });

    runtime.run_to_completion();
    let child = client.join().unwrap();
    assert!(
        child.status.success(),
        "{}",
        String::from_utf8_lossy(&child.stderr)
    );
    let child_lines: Vec<_> = String::from_utf8(child.stdout)
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect();
    assert!(
        child_lines.contains(&"/one /one:".to_string()),
        "{child_lines:?}"
    );
    assert!(
        child_lines.contains(&"/two /two:PAYLOAD".to_string()),
        "{child_lines:?}"
    );
    assert_eq!(
        String::from_utf8(out.0.borrow().clone()).unwrap().trim(),
        "streams 2\nwindow 65528"
    );
}

#[test]
fn secure_server_negotiates_h2_with_node_client() {
    if Command::new("node").arg("--version").output().is_err()
        || Command::new("openssl").arg("version").output().is_err()
    {
        return;
    }
    let directory = std::env::temp_dir().join(format!("lumen-http2-server-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let certificate = directory.join("cert.pem");
    let key = directory.join("key.pem");
    let generated = Command::new("openssl")
        .args([
            "req", "-x509", "-newkey", "rsa:2048", "-sha256", "-days", "1", "-nodes",
        ])
        .arg("-keyout")
        .arg(&key)
        .arg("-out")
        .arg(&certificate)
        .args([
            "-subj",
            "/CN=localhost",
            "-addext",
            "subjectAltName=DNS:localhost",
        ])
        .output()
        .unwrap();
    assert!(generated.status.success());
    let mut runtime = Runtime::new();
    runtime.engine().ctx().op_state().put(ConsoleOut {
        out: Box::new(Captured::default()),
        err: Box::new(Captured::default()),
    });
    let source = format!(
        r#"
        const fs = require("node:fs"), http2 = require("node:http2");
        const server = http2.createSecureServer({{
          cert: fs.readFileSync({certificate:?}), key: fs.readFileSync({key:?})
        }}, (request, response) => {{ response.end("secure:" + request.url); server.close(); }});
        server.listen(0, "127.0.0.1");
        server.address().port;
    "#
    );
    let port = start_server(&mut runtime, &source);
    let client = std::thread::spawn(move || {
        let source = format!(
            r#"
          const http2 = require("node:http2");
          const client = http2.connect("https://localhost:{port}", {{ rejectUnauthorized: false }});
          client.on("connect", () => console.log("alpn", client.socket.alpnProtocol));
          const request = client.request({{ ":path": "/secure" }});
          let body = "";
          request.on("data", chunk => body += chunk);
          request.on("end", () => {{ console.log("body", body); client.close(); }});
          request.end();
        "#
        );
        Command::new("node").args(["-e", &source]).output().unwrap()
    });

    runtime.run_to_completion();
    let child = client.join().unwrap();
    let _ = std::fs::remove_dir_all(directory);
    assert!(
        child.status.success(),
        "{}",
        String::from_utf8_lossy(&child.stderr)
    );
    assert_eq!(
        String::from_utf8(child.stdout)
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        ["alpn h2", "body secure:/secure"]
    );
}

#[test]
fn compat_response_guards_headers_after_send() {
    if Command::new("node").arg("--version").output().is_err() {
        return;
    }
    let mut runtime = Runtime::new();
    let out = Captured::default();
    runtime.engine().ctx().op_state().put(ConsoleOut {
        out: Box::new(out.clone()),
        err: Box::new(Captured::default()),
    });
    let port = start_server(
        &mut runtime,
        include_str!("fixtures/http2_headers_sent.cjs"),
    );
    let client = std::thread::spawn(move || {
        Command::new("node")
            .args([
                "-e",
                include_str!("fixtures/http2_headers_sent_client.cjs"),
                &port.to_string(),
            ])
            .output()
            .unwrap()
    });
    runtime.run_to_completion();
    let child = client.join().unwrap();
    assert!(
        child.status.success(),
        "{}",
        String::from_utf8_lossy(&child.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&child.stdout).trim(),
        "http2 headers sent: 7"
    );
    let output = String::from_utf8(out.0.borrow().clone()).unwrap();
    let mut guards: Vec<_> = output
        .lines()
        .filter(|line| line.starts_with("guards "))
        .collect();
    guards.sort_unstable();
    assert_eq!(
        guards,
        [
            "guards /cork",
            "guards /end",
            "guards /flush",
            "guards /head",
            "guards /invalid",
            "guards /stream",
            "guards /write",
        ]
    );
}

#[test]
fn compat_response_rejects_null_header_values_before_mutation() {
    if Command::new("node").arg("--version").output().is_err() {
        return;
    }
    let mut runtime = Runtime::new();
    let port = start_server(&mut runtime, include_str!("fixtures/http2_null_header.cjs"));
    let client = std::thread::spawn(move || {
        Command::new("node")
            .args([
                "-e",
                include_str!("fixtures/http2_null_header_client.cjs"),
                &port.to_string(),
            ])
            .output()
            .unwrap()
    });
    runtime.run_to_completion();
    let child = client.join().unwrap();
    assert!(
        child.status.success(),
        "{}",
        String::from_utf8_lossy(&child.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&child.stdout).trim(),
        "http2 null header guards: 2"
    );
}

#[test]
fn compat_response_rejects_live_null_chunks_without_queueing_them() {
    if Command::new("node").arg("--version").output().is_err() {
        return;
    }
    let mut runtime = Runtime::new();
    let out = Captured::default();
    runtime.engine().ctx().op_state().put(ConsoleOut {
        out: Box::new(out.clone()),
        err: Box::new(Captured::default()),
    });
    let port = start_server(&mut runtime, include_str!("fixtures/http2_null_chunk.cjs"));
    let client = std::thread::spawn(move || {
        Command::new("node")
            .args([
                "-e",
                include_str!("fixtures/http2_null_chunk_client.cjs"),
                &port.to_string(),
            ])
            .output()
            .unwrap()
    });
    runtime.run_to_completion();
    let child = client.join().unwrap();
    assert!(
        child.status.success(),
        "{}",
        String::from_utf8_lossy(&child.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&child.stdout).trim(),
        "http2 null chunk guards: 5"
    );
    let output = String::from_utf8(out.0.borrow().clone()).unwrap();
    let mut finished: Vec<_> = output
        .lines()
        .filter(|line| line.starts_with("finished "))
        .collect();
    finished.sort_unstable();
    assert_eq!(
        finished,
        [
            "finished /cork",
            "finished /end-null",
            "finished /fresh",
            "finished /head",
            "finished /write",
        ]
    );
}

#[test]
fn compat_response_reports_write_after_end_before_checking_the_chunk() {
    if Command::new("node").arg("--version").output().is_err() {
        return;
    }
    let mut runtime = Runtime::new();
    let out = Captured::default();
    runtime.engine().ctx().op_state().put(ConsoleOut {
        out: Box::new(out.clone()),
        err: Box::new(Captured::default()),
    });
    let port = start_server(
        &mut runtime,
        include_str!("fixtures/http2_write_after_end.cjs"),
    );
    let client = std::thread::spawn(move || {
        Command::new("node")
            .args([
                "-e",
                include_str!("fixtures/http2_write_after_end_client.cjs"),
                &port.to_string(),
            ])
            .output()
            .unwrap()
    });
    runtime.run_to_completion();
    let child = client.join().unwrap();
    assert!(
        child.status.success(),
        "{}",
        String::from_utf8_lossy(&child.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&child.stdout).trim(),
        "http2 write after end: 7"
    );
    let output = String::from_utf8(out.0.borrow().clone()).unwrap();
    assert_eq!(
        output
            .lines()
            .filter(|line| line.starts_with("write after end "))
            .count(),
        7
    );
}

#[test]
fn raw_server_stream_rejects_invalid_chunks_before_queueing() {
    if Command::new("node").arg("--version").output().is_err() {
        return;
    }
    let mut runtime = Runtime::new();
    let out = Captured::default();
    runtime.engine().ctx().op_state().put(ConsoleOut {
        out: Box::new(out.clone()),
        err: Box::new(Captured::default()),
    });
    let port = start_server(
        &mut runtime,
        include_str!("fixtures/http2_raw_chunk_validation.cjs"),
    );
    let client = std::thread::spawn(move || {
        Command::new("node")
            .args([
                "-e",
                include_str!("fixtures/http2_raw_chunk_validation_client.cjs"),
                &port.to_string(),
            ])
            .output()
            .unwrap()
    });
    runtime.run_to_completion();
    let child = client.join().unwrap();
    assert!(
        child.status.success(),
        "{}",
        String::from_utf8_lossy(&child.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&child.stdout).trim(),
        "raw HTTP2 validation: ok"
    );
    let output = String::from_utf8(out.0.borrow().clone()).unwrap();
    assert_eq!(
        output
            .lines()
            .filter(|line| *line == "raw finished")
            .count(),
        1
    );
}

#[test]
fn destroyed_server_stream_resets_only_its_own_http2_stream() {
    if Command::new("node").arg("--version").output().is_err() {
        return;
    }
    let mut runtime = Runtime::new();
    let out = Captured::default();
    runtime.engine().ctx().op_state().put(ConsoleOut {
        out: Box::new(out.clone()),
        err: Box::new(Captured::default()),
    });
    let port = start_server(
        &mut runtime,
        include_str!("fixtures/http2_destroyed_stream.cjs"),
    );
    let client = std::thread::spawn(move || {
        Command::new("node")
            .args([
                "-e",
                include_str!("fixtures/http2_destroyed_stream_client.cjs"),
                &port.to_string(),
            ])
            .output()
            .unwrap()
    });
    runtime.run_to_completion();
    let child = client.join().unwrap();
    assert!(
        child.status.success(),
        "{}",
        String::from_utf8_lossy(&child.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&child.stdout).trim(),
        "http2 destroyed streams: 30 + raw trailer sequence"
    );
    let output = String::from_utf8(out.0.borrow().clone()).unwrap();
    let mut events: Vec<_> = output
        .lines()
        .filter(|line| line.starts_with("destroyed "))
        .collect();
    events.sort_unstable();
    assert_eq!(
        events,
        [
            "destroyed /abort",
            "destroyed /abort-custom",
            "destroyed /active-end",
            "destroyed /active-raw-end",
            "destroyed /active-raw-two",
            "destroyed /active-two",
            "destroyed /active-write",
            "destroyed /closed-error",
            "destroyed /compat-callback",
            "destroyed /compat-ending",
            "destroyed /compat-finish",
            "destroyed /ending",
            "destroyed /error",
            "destroyed /finished",
            "destroyed /late-end",
            "destroyed /late-end-error",
            "destroyed /manual-abort",
            "destroyed /pending-end",
            "destroyed /plain",
            "destroyed /queued",
            "destroyed /raw-callback",
            "destroyed /raw-ended-error",
            "destroyed /raw-not-ended-error",
            "destroyed /trailer",
            "destroyed /wrapped-abort",
            "destroyed /wrapped-active",
            "destroyed /wrapped-destroy",
            "destroyed /wrapped-only"
        ]
    );
}

#[test]
fn official_compat_response_controls_abort_lifecycle_despite_extra_wrappers() {
    let mut runtime = Runtime::new();
    // Lumen's public constructor permits an extra compatibility wrapper.
    // Only the actual server-owned request response may govern abort state.
    let source = r#"
        const assert = require("node:assert/strict");
        const h = require("node:http2");
        const events = [];
        const extra = new WeakMap();
        const server = h.createServer((request, response) => {
            const stream = response.stream;
            const path = request.url;
            assert.ok(extra.has(stream));
            request.on("aborted", () => events.push(path + ":request-aborted"));
            stream.on("aborted", () => events.push(path + ":stream-aborted"));
            stream.on("close", () => events.push(path + ":closed"));
            if (path === "/completed") {
                response.on("finish", () => stream.destroy());
                response.end("done");
            } else {
                // A separate manually constructed wrapper ending cannot
                // suppress abort while the official response is still open.
                extra.get(stream).end();
                stream.destroy();
            }
        });
        server.on("stream", stream => {
            extra.set(stream, new h.Http2ServerResponse(stream));
        });
        server.listen(0, "127.0.0.1");
        const client = h.connect("http://127.0.0.1:" + server.address().port);
        let count = 0;
        for (const path of ["/completed", "/open"]) {
            const req = client.request({":path": path});
            let body = "";
            req.on("data", chunk => { body += chunk; });
            req.on("close", () => {
                assert.strictEqual(body, path === "/completed" ? "done" : "");
                if (++count === 2) { client.close(); server.close(); }
            });
            req.end();
        }
    "#;
    if let Completion::Throw { name, message } = runtime.eval(source).unwrap() {
        panic!("{name}: {message}");
    }
    match runtime.eval("events.sort().join(',')").unwrap() {
        Completion::Value(events) => assert_eq!(
            events,
            "/completed:closed,/open:closed,/open:request-aborted,/open:stream-aborted"
        ),
        Completion::Throw { name, message } => panic!("{name}: {message}"),
    }
}

#[test]
fn destroy_preserves_shared_http2_admission_and_peer_reset() {
    if Command::new("node").arg("--version").output().is_err() {
        return;
    }
    let mut runtime = Runtime::new();
    let out = Captured::default();
    runtime.engine().ctx().op_state().put(ConsoleOut {
        out: Box::new(out.clone()),
        err: Box::new(Captured::default()),
    });
    let port = start_server(
        &mut runtime,
        include_str!("fixtures/http2_destroy_admission.cjs"),
    );
    let client = std::thread::spawn(move || {
        Command::new("node")
            .args([
                "-e",
                include_str!("fixtures/http2_destroy_admission_client.cjs"),
                &port.to_string(),
            ])
            .output()
            .unwrap()
    });
    runtime.run_to_completion();
    let child = client.join().unwrap();
    assert!(
        child.status.success(),
        "{}",
        String::from_utf8_lossy(&child.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&child.stdout).trim(),
        "http2 destroy admissions: 20"
    );
    let output = String::from_utf8(out.0.borrow().clone()).unwrap();
    let mut events: Vec<_> = output
        .lines()
        .filter(|line| line.starts_with("admission "))
        .collect();
    events.sort_unstable();
    assert_eq!(
        events,
        [
            "admission /compat-error",
            "admission /compat-error-corked-end",
            "admission /compat-first",
            "admission /compat-first-cork",
            "admission /compat-later",
            "admission /compat-later-cork",
            "admission /compat-later-pending",
            "admission /compat-second-cork",
            "admission /error-later",
            "admission /raw-error",
            "admission /raw-first",
            "admission /raw-first-cork",
            "admission /raw-later",
            "admission /raw-later-cork",
            "admission /raw-later-pending",
            "admission /raw-second-cork",
            "admission /remote",
            "admission /remote-reentrant",
            "admission /signal",
            "admission /signal-custom",
        ]
    );
}

#[test]
fn compatibility_pipeline_reports_source_errors_and_premature_destination_close() {
    if Command::new("node").arg("--version").output().is_err() {
        return;
    }
    let mut runtime = Runtime::new();
    let out = Captured::default();
    runtime.engine().ctx().op_state().put(ConsoleOut {
        out: Box::new(out.clone()),
        err: Box::new(Captured::default()),
    });
    let port = start_server(
        &mut runtime,
        include_str!("fixtures/http2_pipeline_destroy.cjs"),
    );
    let client = std::thread::spawn(move || {
        Command::new("node")
            .args([
                "-e",
                include_str!("fixtures/http2_pipeline_destroy_client.cjs"),
                &port.to_string(),
            ])
            .output()
            .unwrap()
    });
    runtime.run_to_completion();
    let child = client.join().unwrap();
    assert!(
        child.status.success(),
        "{}",
        String::from_utf8_lossy(&child.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&child.stdout).trim(),
        "http2 pipeline destruction: 31"
    );
    let output = String::from_utf8(out.0.borrow().clone()).unwrap();
    let mut events: Vec<_> = output
        .lines()
        .filter(|line| line.starts_with("pipeline "))
        .collect();
    events.sort_unstable();
    assert_eq!(
        events,
        [
            "pipeline /already-ended",
            "pipeline /ended-before-reset",
            "pipeline /generator-source-error",
            "pipeline /generator-throw",
            "pipeline /manual-before-after",
            "pipeline /manual-raw",
            "pipeline /manual-response",
            "pipeline /normal",
            "pipeline /normal-generator",
            "pipeline /normal-generator-transform",
            "pipeline /normal-iterable",
            "pipeline /normal-transform",
            "pipeline /open-iterable",
            "pipeline /pre-reset-eof",
            "pipeline /pre-reset-error-eof",
            "pipeline /pre-reset-open",
            "pipeline /prequeued",
            "pipeline /raw-error",
            "pipeline /raw-listener",
            "pipeline /response-end",
            "pipeline /response-error",
            "pipeline /response-plain",
            "pipeline /setup-ended-reset",
            "pipeline /setup-reset-eof",
            "pipeline /setup-reset-open",
            "pipeline /setup-source-error",
            "pipeline /source-end-handler",
            "pipeline /source-end-later",
            "pipeline /source-eof-reset",
            "pipeline /source-error",
            "pipeline /source-error-transform",
        ]
    );
}

#[test]
fn destroy_after_close_and_header_end_stream_preserves_lifecycle() {
    if Command::new("node").arg("--version").output().is_err() {
        return;
    }
    let mut runtime = Runtime::new();
    let out = Captured::default();
    runtime.engine().ctx().op_state().put(ConsoleOut {
        out: Box::new(out.clone()),
        err: Box::new(Captured::default()),
    });
    let port = start_server(
        &mut runtime,
        include_str!("fixtures/http2_close_destroy.cjs"),
    );
    let client = std::thread::spawn(move || {
        Command::new("node")
            .args([
                "-e",
                include_str!("fixtures/http2_close_destroy_client.cjs"),
                &port.to_string(),
            ])
            .output()
            .unwrap()
    });
    runtime.run_to_completion();
    let child = client.join().unwrap();
    assert!(
        child.status.success(),
        "{}",
        String::from_utf8_lossy(&child.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&child.stdout).trim(),
        "http2 close/destroy: 6"
    );
    let output = String::from_utf8(out.0.borrow().clone()).unwrap();
    let mut events: Vec<_> = output
        .lines()
        .filter(|line| line.starts_with("close-destroy "))
        .collect();
    events.sort_unstable();
    assert_eq!(
        events,
        [
            "close-destroy /close",
            "close-destroy /close-later",
            "close-destroy /close-raw",
            "close-destroy /end",
            "close-destroy /end-error",
            "close-destroy /no-end",
        ]
    );
}
