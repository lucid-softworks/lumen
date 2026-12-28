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

fn start_server(runtime: &mut Runtime, source: &str) -> u16 {
    match runtime.engine().eval(source, false).expect("source parses") {
        Completion::Value(port) => port.parse().expect("server bound a port"),
        Completion::Throw { name, message } => panic!("uncaught {name}: {message}"),
    }
}

#[test]
fn compat_response_supports_append_header_and_case_insensitive_write_head_with_node_client() {
    if Command::new("node").arg("--version").output().is_err() {
        return;
    }
    let mut runtime = Runtime::new();
    runtime.engine().ctx().op_state().put(ConsoleOut {
        out: Box::new(Captured::default()),
        err: Box::new(Captured::default()),
    });
    let source = r#"
        const assert = require("node:assert/strict");
        const http2 = require("node:http2");
        const dated = "a=1; Expires=Wed, 21 Oct 2026 07:28:00 GMT";
        const server = http2.createServer((req, res) => {
          assert.strictEqual(Object.getPrototypeOf(res.getHeaders()), null);
          assert.strictEqual(res.hasHeader("toString"), false);
          assert.strictEqual(res.hasHeader("constructor"), false);

          for (const act of [
            () => res.appendHeader(1, "v"),
            () => res.getHeader(1),
            () => res.hasHeader(1),
          ]) assert.throws(act, { code: "ERR_INVALID_ARG_TYPE" });
          for (const act of [
            () => res.setHeader(":status", 200),
            () => res.setHeader(" :status ", 200),
            () => res.appendHeader(":path", "/"),
            () => res.writeHead(200, { ":status": 201 }),
          ]) assert.throws(act, { code: "ERR_HTTP2_PSEUDOHEADER_NOT_ALLOWED" });
          for (const act of [
            () => res.setHeader("", "v"),
            () => res.setHeader("   ", "v"),
            () => res.appendHeader("bad name", "v"),
          ]) assert.throws(act, { code: "ERR_INVALID_HTTP_TOKEN" });
          for (const act of [
            () => res.setHeader("X-Undef", undefined),
            () => res.appendHeader(" X-Undef ", undefined),
          ]) assert.throws(act, {
            code: "ERR_HTTP2_INVALID_HEADER_VALUE",
            message: 'Invalid value "undefined" for header "x-undef"',
          });
          assert.throws(
            () => res.writeHead(200, ["x-odd", "1", "x-missing"]),
            { code: "ERR_INVALID_ARG_VALUE" },
          );
          assert.strictEqual(res.headersSent, false);

          switch (req.url) {
            case "/append": {
              const liveSet = ["1"];
              res.setHeader("x-a", liveSet);
              assert.strictEqual(res.getHeader("x-a"), liveSet);
              liveSet.push("2");

              const liveFirstAppend = ["f1"];
              res.appendHeader("x-first-append", liveFirstAppend);
              assert.strictEqual(res.getHeader("x-first-append"), liveFirstAppend);
              liveFirstAppend.push("f2");

              res.setHeader(" X-T ", "1");
              assert.strictEqual(res.hasHeader(" x-t "), true);
              assert.strictEqual(res.getHeader(" X-T "), "1");
              res.appendHeader(" x-t ", "2");
              res.setHeader(" X-Drop ", "gone");
              res.removeHeader(" x-drop ");
              assert.strictEqual(res.hasHeader("x-drop"), false);

              const input = ["b=2", "c=3; HttpOnly"];
              assert.strictEqual(res.appendHeader("Set-Cookie", dated), undefined);
              assert.strictEqual(res.getHeader("set-cookie"), dated);
              assert.strictEqual(res.appendHeader("set-cookie", input), undefined);
              input.push("mutated");
              assert.deepStrictEqual(res.getHeader("SET-COOKIE"), [dated, "b=2", "c=3; HttpOnly"]);
              res.setHeader("X-Custom", "first");
              res.appendHeader("x-custom", "second");
              res.appendHeader("X-CUSTOM", ["third", "fourth"]);
              assert.deepStrictEqual(
                res.getHeaderNames(),
                ["x-a", "x-first-append", "x-t", "set-cookie", "x-custom"],
              );
              assert.strictEqual(res.hasHeader("X-CUSTOM"), true);
              res.end("append");
              assert.throws(() => res.appendHeader(1, "v"), { code: "ERR_INVALID_ARG_TYPE" });
              assert.throws(() => res.appendHeader("x-late", "1"), { code: "ERR_HTTP2_HEADERS_SENT" });
              break;
            }
            case "/write-head-object": {
              res.setHeader("set-cookie", "old=0");
              res.setHeader("location", "/old");
              res.setHeader("x-keep", "kept");
              res.writeHead(201, "Ignored Status Message", {
                "Set-Cookie": [dated, "b=2"],
                "Location": "/new",
              });
              assert.deepStrictEqual(res.getHeader("set-cookie"), [dated, "b=2"]);
              assert.strictEqual(res.getHeader("location"), "/new");
              res.end("object");
              break;
            }
            case "/write-head-flat": {
              res.setHeader("set-cookie", "old=0");
              res.writeHead(202, [
                "Set-Cookie", "f1=1",
                "set-cookie", "f2=2",
                "X-Flat", "v1",
                "x-flat", "v2",
              ]);
              res.end("flat");
              break;
            }
            case "/write-head-tuples": {
              res.setHeader("set-cookie", "old=0");
              res.writeHead(203, [
                ["Set-Cookie", "t1=1"],
                ["set-cookie", "t2=2"],
              ]);
              res.end("tuples");
              break;
            }
          }
        });
        server.on("session", session => session.on("close", () => server.close()));
        server.listen(0, "127.0.0.1");
        server.address().port;
    "#;
    let port = start_server(&mut runtime, source);
    let client = std::thread::spawn(move || {
        let client_source = format!(
            r#"
            const assert = require("node:assert/strict");
            const http2 = require("node:http2");
            const dated = "a=1; Expires=Wed, 21 Oct 2026 07:28:00 GMT";
            const client = http2.connect("http://127.0.0.1:{port}");
            setTimeout(() => {{ client.destroy(); process.exitCode = 1; }}, 10000).unref();
            const paths = ["/append", "/write-head-object", "/write-head-flat", "/write-head-tuples"];
            let completed = 0;
            for (const path of paths) {{
              const req = client.request({{ ":path": path }});
              let headers, body = "";
              req.on("response", h => {{ headers = h; }});
              req.on("data", chunk => {{ body += chunk; }});
              req.on("end", () => {{
                if (path === "/append") {{
                  assert.strictEqual(headers[":status"], 200);
                  assert.strictEqual(headers["x-a"], "1, 2");
                  assert.strictEqual(headers["x-first-append"], "f1, f2");
                  assert.strictEqual(headers["x-t"], "1, 2");
                  assert.strictEqual(headers["x-drop"], undefined);
                  assert.deepStrictEqual(headers["set-cookie"], [dated, "b=2", "c=3; HttpOnly"]);
                  assert.strictEqual(headers["x-custom"], "first, second, third, fourth");
                  assert.strictEqual(body, "append");
                }} else if (path === "/write-head-object") {{
                  assert.strictEqual(headers[":status"], 201);
                  assert.deepStrictEqual(headers["set-cookie"], [dated, "b=2"]);
                  assert.strictEqual(headers["location"], "/new");
                  assert.strictEqual(headers["x-keep"], "kept");
                  assert.strictEqual(body, "object");
                }} else if (path === "/write-head-flat") {{
                  assert.strictEqual(headers[":status"], 202);
                  assert.deepStrictEqual(headers["set-cookie"], ["f1=1", "f2=2"]);
                  assert.strictEqual(headers["x-flat"], "v1, v2");
                  assert.strictEqual(body, "flat");
                }} else {{
                  assert.strictEqual(headers[":status"], 203);
                  assert.deepStrictEqual(headers["set-cookie"], ["t1=1", "t2=2"]);
                  assert.strictEqual(body, "tuples");
                }}
                if (++completed === paths.length) {{
                  console.log("compat-ok", completed);
                  client.close();
                }}
              }});
              req.end();
            }}
            "#
        );
        Command::new("node")
            .args(["-e", &client_source])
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
    assert_eq!(String::from_utf8_lossy(&child.stdout).trim(), "compat-ok 4");
}

#[test]
fn in_process_compat_response_handles_append_and_write_head_overrides() {
    let mut runtime = Runtime::new();
    let source = r#"
        const assert = require("node:assert/strict");
        const http2 = require("node:http2");
        const server = http2.createServer((req, res) => {
          if (req.url === "/one") {
            const values = ["1"];
            res.setHeader(" X-A ", values);
            assert.strictEqual(res.getHeader("x-a"), values);
            values.push("2");
            res.appendHeader("Set-Cookie", "a=1");
            res.appendHeader("set-cookie", "b=2");
            res.end("1");
          } else {
            res.setHeader("set-cookie", "old=0");
            res.writeHead(200, { "Set-Cookie": ["c=3", "d=4"], " X-A ": "3" });
            res.end("2");
          }
        });
        server.on("session", session => session.on("close", () => server.close()));
        server.listen(0, "127.0.0.1", () => {
          const client = http2.connect("http://127.0.0.1:" + server.address().port);
          let left = 2;
          const finish = () => { if (--left === 0) client.close(); };
          for (const [path, expectedCookies, expectedXA] of [
            ["/one", ["a=1", "b=2"], "1, 2"],
            ["/two", ["c=3", "d=4"], "3"],
          ]) {
            const req = client.request({ ":path": path });
            req.on("response", headers => {
              assert.deepStrictEqual(headers["set-cookie"], expectedCookies);
              assert.strictEqual(headers["x-a"], expectedXA);
            });
            req.resume();
            req.on("end", finish);
            req.end();
          }
        });
    "#;
    if let Completion::Throw { name, message } = runtime.eval(source).expect("source parses") {
        panic!("uncaught {name}: {message}");
    }
}

#[test]
fn compat_response_drops_connection_header_and_emits_unsupported_warning() {
    if Command::new("node").arg("--version").output().is_err() {
        return;
    }
    let mut runtime = Runtime::new();
    runtime.engine().ctx().op_state().put(ConsoleOut {
        out: Box::new(Captured::default()),
        err: Box::new(Captured::default()),
    });
    let source = r#"
        const assert = require("node:assert/strict");
        const http2 = require("node:http2");
        const warnings = [];
        process.on("warning", w => warnings.push({ name: w.name, message: w.message }));
        const server = http2.createServer((req, res) => {
          if (req.url === "/set") {
            assert.throws(
              () => res.setHeader("Connection", undefined),
              { code: "ERR_HTTP2_INVALID_HEADER_VALUE" },
            );
            assert.throws(
              () => res.appendHeader("Connection", null),
              { code: "ERR_HTTP2_INVALID_HEADER_VALUE" },
            );
            res.setHeader("Connection", "keep-alive");
            assert.strictEqual(res.hasHeader("connection"), false);
            assert.strictEqual(res.getHeader("connection"), undefined);
            res.end("set");
            assert.throws(
              () => res.setHeader("Connection", "keep-alive"),
              { code: "ERR_HTTP2_HEADERS_SENT" },
            );
          } else if (req.url === "/append") {
            res.appendHeader("Connection", "keep-alive");
            assert.strictEqual(res.hasHeader("connection"), false);
            assert.strictEqual(res.getHeader("connection"), undefined);
            res.end("append");
          } else if (req.url === "/write-obj") {
            res.writeHead(200, { Connection: "keep-alive", "X-Ok": "1" });
            assert.strictEqual(res.hasHeader("connection"), false);
            assert.strictEqual(res.getHeader("connection"), undefined);
            res.end("obj");
          } else if (req.url === "/write-tuples") {
            res.writeHead(200, [["Connection", "keep-alive"], ["Connection", "close"], ["X-Ok", "2"]]);
            assert.strictEqual(res.hasHeader("connection"), false);
            assert.strictEqual(res.getHeader("connection"), undefined);
            res.end("tuples");
          } else {
            res.writeHead(200, ["Connection", "keep-alive", "X-Ok", "3"]);
            assert.strictEqual(res.hasHeader("connection"), false);
            assert.strictEqual(res.getHeader("connection"), undefined);
            res.end("flat");
          }
        });
        server.on("session", session => {
          session.on("close", () => {
            assert.strictEqual(warnings.length, 1);
            assert.strictEqual(warnings[0].name, "UnsupportedWarning");
            assert.strictEqual(
              warnings[0].message,
              "The provided connection header is not valid, the value will be dropped from the header and will never be in use.",
            );
            server.close();
          });
        });
        server.listen(0, "127.0.0.1");
        server.address().port;
    "#;
    let port = start_server(&mut runtime, source);
    let client = std::thread::spawn(move || {
        let client_source = format!(
            r#"
            const assert = require("node:assert/strict");
            const http2 = require("node:http2");
            const client = http2.connect("http://127.0.0.1:{port}");
            setTimeout(() => {{ client.destroy(); process.exitCode = 1; }}, 10000).unref();
            const cases = [
              ["/set", undefined],
              ["/append", undefined],
              ["/write-obj", "1"],
              ["/write-tuples", "2"],
              ["/write-flat", "3"],
            ];
            let completed = 0;
            for (const [path, expectedOk] of cases) {{
              const req = client.request({{ ":path": path }});
              let headers = null;
              req.on("response", h => {{ headers = h; }});
              req.on("error", err => {{ throw err; }});
              req.resume();
              req.on("close", () => {{
                assert.strictEqual(headers[":status"], 200);
                assert.strictEqual(headers.connection, undefined);
                assert.strictEqual(headers["x-ok"], expectedOk);
                assert.strictEqual(req.rstCode, 0);
                if (++completed === cases.length) {{
                  console.log("conn-ok", completed);
                  client.close();
                }}
              }});
              req.end();
            }}
            "#
        );
        Command::new("node")
            .args(["-e", &client_source])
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
    assert_eq!(String::from_utf8_lossy(&child.stdout).trim(), "conn-ok 5");
}
