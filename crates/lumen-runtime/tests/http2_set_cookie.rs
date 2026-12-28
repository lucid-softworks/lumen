use std::cell::RefCell;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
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
fn server_emits_separate_set_cookie_and_multi_value_headers_to_node_client() {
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
          if (req.url === "/compat-multi") {
            res.setHeader("set-cookie", [dated, "b=2; Path=/; HttpOnly"]);
            res.setHeader("x-multi", ["one", "two"]);
            res.setHeader("x-empty", []);
            assert.throws(
              () => res.setHeader("x-undef", undefined),
              { code: "ERR_HTTP2_INVALID_HEADER_VALUE" },
            );
            res.end("multi");
          } else if (req.url === "/compat-single") {
            res.setHeader("set-cookie", "only=1");
            res.end("single");
          } else if (req.url === "/stream-respond") {
            assert.throws(
              () => res.stream.respond({ ":status": 200, location: ["/a", "/b"] }),
              { code: "ERR_HTTP2_HEADER_SINGLE_VALUE" },
            );
            assert.strictEqual(res.stream.headersSent, false);
            res.stream.respond({ "set-cookie": ["s1=1", "s2=2"], "x-undef": undefined, ":status": 200 });
            res.stream.end("stream");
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
            const paths = ["/compat-multi", "/compat-single", "/stream-respond"];
            let done = 0;
            for (const path of paths) {{
              const req = client.request({{ ":path": path }});
              let headers, rawHeaders, body = "";
              req.on("response", (h, _flags, raw) => {{ headers = h; rawHeaders = raw; }});
              req.on("data", chunk => body += chunk);
              req.on("end", () => {{
                assert.strictEqual(headers[":status"], 200);
                const rawPairs = [];
                for (let i = 0; i < rawHeaders.length; i += 2) {{
                  if (rawHeaders[i] === "set-cookie" || rawHeaders[i] === "x-multi")
                    rawPairs.push([rawHeaders[i], rawHeaders[i + 1]]);
                }}
                if (path === "/compat-multi") {{
                  assert.deepStrictEqual(headers["set-cookie"], [dated, "b=2; Path=/; HttpOnly"]);
                  assert.strictEqual(headers["x-multi"], "one, two");
                  assert.strictEqual(headers["x-empty"], undefined);
                  assert.strictEqual(headers["x-undef"], undefined);
                  assert.deepStrictEqual(rawPairs, [
                    ["set-cookie", dated],
                    ["set-cookie", "b=2; Path=/; HttpOnly"],
                    ["x-multi", "one"],
                    ["x-multi", "two"],
                  ]);
                  assert.strictEqual(body, "multi");
                }} else if (path === "/compat-single") {{
                  assert.deepStrictEqual(headers["set-cookie"], ["only=1"]);
                  assert.strictEqual(body, "single");
                }} else {{
                  assert.deepStrictEqual(headers["set-cookie"], ["s1=1", "s2=2"]);
                  assert.strictEqual(body, "stream");
                }}
                if (++done === paths.length) {{
                  console.log("verified", done);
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
    assert_eq!(String::from_utf8_lossy(&child.stdout).trim(), "verified 3");
}

#[test]
fn client_sends_array_headers_and_receives_separate_cookies_from_node_server() {
    if Command::new("node").arg("--version").output().is_err() {
        return;
    }
    let reservation = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = reservation.local_addr().unwrap().port();
    drop(reservation);
    let server_source = format!(
        r#"
        const assert = require("node:assert/strict");
        const http2 = require("node:http2");
        const server = http2.createServer((req, res) => {{
          if (req.url === "/cookies") {{
            assert.strictEqual(req.headers.cookie, "c1=1; c2=2");
            assert.strictEqual(req.headers["x-req"], "r1, r2");
            assert.strictEqual(req.headers["x-empty"], undefined);
            const rawCookies = [];
            for (let i = 0; i < req.rawHeaders.length; i += 2) {{
              if (req.rawHeaders[i] === "cookie") rawCookies.push(req.rawHeaders[i + 1]);
            }}
            assert.deepStrictEqual(rawCookies, ["c1=1", "c2=2"]);
            res.setHeader("set-cookie", ["n1=1; Expires=Wed, 21 Oct 2026 07:28:00 GMT", "n2=2; Secure"]);
            res.end("two");
          }} else {{
            res.setHeader("set-cookie", "solo=1");
            res.end("one");
          }}
        }});
        server.listen({port}, "127.0.0.1", () => console.log("ready"));
        server.on("session", session => session.on("close", () => server.close()));
        "#
    );
    let mut child = Command::new("node")
        .args(["-e", &server_source])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut ready = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut ready)
        .unwrap();
    assert_eq!(ready.trim(), "ready");

    let mut runtime = Runtime::new();
    let out = Captured::default();
    runtime.engine().ctx().op_state().put(ConsoleOut {
        out: Box::new(out.clone()),
        err: Box::new(Captured::default()),
    });
    let source = format!(
        r#"
        const assert = require("node:assert/strict");
        const http2 = require("node:http2");
        const client = http2.connect("http://127.0.0.1:{port}");
        assert.throws(
          () => client.request({{ ":path": "/bad", "content-length": ["0", "0"] }}),
          {{ code: "ERR_HTTP2_HEADER_SINGLE_VALUE" }},
        );
        let done = 0;
        const r1 = client.request({{
          ":path": "/cookies",
          cookie: ["c1=1", "c2=2"],
          "x-req": ["r1", "r2"],
          "x-empty": [],
          "x-undef": undefined,
        }});
        assert.strictEqual(r1.id, 1);
        r1.on("response", (headers, _flags, rawHeaders) => {{
          assert.deepStrictEqual(headers["set-cookie"], [
            "n1=1; Expires=Wed, 21 Oct 2026 07:28:00 GMT",
            "n2=2; Secure",
          ]);
          const rawCookies = [];
          for (let i = 0; i < rawHeaders.length; i += 2) {{
            if (rawHeaders[i] === "set-cookie") rawCookies.push(rawHeaders[i + 1]);
          }}
          assert.deepStrictEqual(rawCookies, [
            "n1=1; Expires=Wed, 21 Oct 2026 07:28:00 GMT",
            "n2=2; Secure",
          ]);
        }});
        r1.resume();
        r1.on("end", () => {{ if (++done === 2) {{ console.log("client-ok"); client.close(); }} }});
        r1.end();

        const r2 = client.request({{ ":path": "/single" }});
        r2.on("response", headers => {{
          assert.deepStrictEqual(headers["set-cookie"], ["solo=1"]);
        }});
        r2.resume();
        r2.on("end", () => {{ if (++done === 2) {{ console.log("client-ok"); client.close(); }} }});
        r2.end();
        "#
    );
    match runtime.eval(&source).expect("source parses") {
        Completion::Value(_) => {}
        Completion::Throw { name, message } => panic!("uncaught {name}: {message}"),
    }
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(out.0.borrow().clone()).unwrap().trim(),
        "client-ok"
    );
}

#[test]
fn lumen_server_and_client_preserve_raw_headers_for_repeated_fields() {
    let mut runtime = Runtime::new();
    let source = r#"
        const assert = require("node:assert/strict");
        const http2 = require("node:http2");
        let streamRaw;
        const server = http2.createServer((req, res) => {
          assert.strictEqual(req.headers.cookie, "a=1; b=2");
          assert.strictEqual(req.headers["x-tag"], "t1, t2");
          assert.deepStrictEqual(req.rawHeaders, streamRaw);
          res.setHeader("set-cookie", ["k1=v1", "k2=v2"]);
          res.end("ok");
        });
        server.on("stream", (_stream, _headers, _flags, rawHeaders) => {
          streamRaw = rawHeaders;
        });
        server.on("session", session => session.on("close", () => server.close()));
        server.listen(0, "127.0.0.1", () => {
          const client = http2.connect("http://127.0.0.1:" + server.address().port);
          const req = client.request({
            ":path": "/in-proc",
            cookie: ["a=1", "b=2"],
            "x-tag": ["t1", "t2"],
          });
          req.on("response", (headers, _flags, rawHeaders) => {
            assert.deepStrictEqual(headers["set-cookie"], ["k1=v1", "k2=v2"]);
            const cookies = [];
            for (let i = 0; i < rawHeaders.length; i += 2) {
              if (rawHeaders[i] === "set-cookie") cookies.push(rawHeaders[i + 1]);
            }
            assert.deepStrictEqual(cookies, ["k1=v1", "k2=v2"]);
          });
          req.resume();
          req.on("end", () => client.close());
          req.end();
        });
    "#;
    if let Completion::Throw { name, message } = runtime.eval(source).expect("source parses") {
        panic!("uncaught {name}: {message}");
    }
}
