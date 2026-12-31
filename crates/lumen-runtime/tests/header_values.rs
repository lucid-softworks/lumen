use lumen_host::Tier;
use lumen_runtime::Runtime;

fn run(source: &str) {
    Runtime::new()
        .eval_module(source, "header_values.mjs")
        .unwrap();
}

#[test]
fn headers_reject_line_breaks_inside_values() {
    run(r#"
        const name = (f) => { try { f(); return "accepted"; } catch (e) { return e.name; } };
        for (const value of ["b\r\nInjected: yes", "b\nc", "b\rc", "b\0c"]) {
          for (const f of [
            () => new Headers({ a: value }), () => new Headers([["a", value]]),
            () => new Headers().append("a", value), () => new Headers().set("a", value),
            () => new Request("http://localhost/", { headers: { a: value } }),
            () => new Response("", { headers: { a: value } }),
          ]) {
            if (name(f) !== "TypeError") throw Error(`${f}: ${JSON.stringify(value)}`);
          }
        }
        // Only HTTP whitespace is trimmed, and only from the ends.
        const got = [" \t\r\nb c \n", "", "\u00a0b", "\vb"].map((v) => new Headers({ a: v }).get("a"));
        if (JSON.stringify(got) !== JSON.stringify(["b c", "", "\u00a0b", "\vb"])) throw Error(JSON.stringify(got));
    "#);
}

#[test]
fn node_http_and_servers_keep_values_on_one_line() {
    run(r#"
        import http from "node:http";
        import net from "node:net";
        const code = (f) => { try { f(); return "accepted"; } catch (e) { return e.code; } };
        const value = "b\r\nInjected: yes";
        const exchange = (port, header) => new Promise((resolve, reject) => {
          let text = "";
          const socket = net.connect(port, "127.0.0.1", () =>
            socket.write(`GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n${header}\r\n\r\n`));
          socket.on("data", (data) => (text += data)).on("close", () => resolve(text)).on("error", reject);
        });
        let seen;
        const server = http.createServer((request, response) => {
          seen = [
            request.headers.x,
            code(() => response.setHeader("a", value)), code(() => response.setHeader("a\r\nb", "c")),
            code(() => response.appendHeader("a", value)), code(() => response.writeHead(200, { a: value })),
          ].join();
          response.setHeader("ok", ["1", "2"]);
          response.end("body");
        });
        await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
        // An open server keeps the runtime alive, which would turn a failure into a hang.
        try {
          const { port } = server.address();
          const client = code(() => http.request({ port, headers: { a: value } }));
          const text = await exchange(port, "X: y");
          if (client !== "ERR_INVALID_CHAR" ||
              seen !== "y,ERR_INVALID_CHAR,ERR_INVALID_HTTP_TOKEN,ERR_INVALID_CHAR,ERR_INVALID_CHAR" ||
              /injected/i.test(text) || !text.includes("\r\nok: 1\r\nok: 2\r\n")) {
            throw Error(`${client} ${seen} ${JSON.stringify(text)}`);
          }
          // One CR before the line feed ends the line. Any other is part of the header.
          for (const header of ["X: a\0b", "X: a\0", "X: a\rb", "X: a\r", "X: a\r\r", "X:\r", "X: a\r\n\r"]) {
            seen = undefined;
            const bad = await exchange(port, header);
            if (!bad.startsWith("HTTP/1.1 400") || seen !== undefined) throw Error(`${JSON.stringify(header)} ${seen} ${bad}`);
          }
        } finally {
          server.close();
        }
    "#);
}

#[test]
fn response_headers_keep_insertion_order_on_the_wire() {
    run(r#"
        import http from "node:http";
        import net from "node:net";
        const server = http.createServer((request, response) => {
          response.setHeader("Zeta", "old");
          response.setHeader("Alpha", "a");
          response.setHeader("Zeta", "z");
          response.end();
        });
        await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
        try {
          const text = await new Promise((resolve, reject) => {
            let data = "";
            const socket = net.connect(server.address().port, "127.0.0.1", () =>
              socket.write("GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n"));
            socket.on("data", chunk => { data += chunk; });
            socket.on("close", () => resolve(data)).on("error", reject);
          });
          if (!/\r\nzeta: z\r\nalpha: a\r\n/i.test(text)) throw Error(text);
        } finally {
          server.close();
        }
    "#);
}

#[test]
fn writehead_list_replaces_a_queued_header_on_the_wire() {
    run(r#"
        import http from "node:http";
        import net from "node:net";
        const exchange = (port) => new Promise((resolve, reject) => {
          let text = "";
          const socket = net.connect(port, "127.0.0.1", () =>
            socket.write("GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n"));
          socket.on("data", (data) => (text += data)).on("close", () => resolve(text)).on("error", reject);
        });
        const server = http.createServer((request, response) => {
          // setHeader queues "old"; the first occurrence in writeHead's list replaces it,
          // and only the later occurrence of the same name appends.
          response.setHeader("X-Test", "old");
          response.writeHead(200, ["X-Test", "one", "X-Test", "two"]);
          response.end("body");
        });
        await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
        // An open server keeps the runtime alive, which would turn a failure into a hang.
        try {
          const text = await exchange(server.address().port);
          if (!/\r\nX-Test: one\r\nX-Test: two\r\n/.test(text) || /old/.test(text)) {
            throw Error(JSON.stringify(text));
          }
        } finally {
          server.close();
        }
    "#);
}

#[test]
fn set_header_and_append_header_convert_each_value_once() {
    run(r#"
        import assert from "node:assert/strict";
        import http from "node:http";
        import net from "node:net";

        const stateful = (first, second) => {
          const state = { count: 0 };
          const value = { toString() { return ++state.count === 1 ? first : second; } };
          return { value, state };
        };

        const exchange = (port, path = "/") => new Promise((resolve, reject) => {
          let data = "";
          const socket = net.connect(port, "127.0.0.1", () =>
            socket.write(`GET ${path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n`));
          socket.on("data", chunk => { data += chunk; });
          socket.on("close", () => resolve(data)).on("error", reject);
        });

        const single = stateful("first", "second");
        const guarded = stateful("safe", "bad\r\nInjected: yes");
        const arrA = stateful("a1", "a2");
        const arrB = stateful("b1", "b2");
        const appFirst = stateful("init1", "init2");
        const appSecond = stateful("app1", "app2");
        const whProg = stateful("wh1", "wh2");
        let receivedClientHeaders = null;
        let handlerError = null;

        const server = http.createServer((req, res) => {
          try {
            if (req.url === "/client") {
              receivedClientHeaders = { ...req.headers };
              res.end("ok");
              return;
            }
            // Single value: getHeader preserves original object, wire gets validated text.
            res.setHeader("X-Single", single.value);
            assert.strictEqual(res.getHeader("x-single"), single.value);

            // Second toString() would inject a header line; must never run.
            res.setHeader("X-Guarded", guarded.value);
            assert.strictEqual(res.getHeader("x-guarded"), guarded.value);

            // Array value: snapshot validated strings even if caller mutates the array later.
            const list = [arrA.value, arrB.value];
            res.setHeader("X-Arr", list);
            assert.strictEqual(res.getHeader("x-arr"), list);
            list[0] = "mutated\r\nInjected: array";

            // Empty array produces no wire header while keeping [] in getHeader.
            res.setHeader("X-Empty", []);
            assert.deepStrictEqual(res.getHeader("x-empty"), []);

            // appendHeader converts existing and appended values once each.
            res.setHeader("X-Append", appFirst.value);
            res.appendHeader("X-Append", appSecond.value);
            assert.deepStrictEqual(res.getHeader("x-append"), [appFirst.value, appSecond.value]);

            // Symbol header values throw TypeError like Node.
            assert.throws(() => res.setHeader("X-Sym", Symbol("s")), TypeError);

            // Progressive writeHead (after setHeader) also converts once.
            res.writeHead(200, { "X-WriteHead": whProg.value });
            assert.strictEqual(res.getHeader("x-writehead"), whProg.value);
            res.end("ok");
          } catch (err) {
            handlerError = err;
            res.end("err");
          }
        });

        await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
        try {
          const { port } = server.address();
          const raw = await exchange(port, "/");
          if (handlerError) throw handlerError;
          assert.ok(raw.includes("\r\nX-Single: first\r\n"), raw);
          assert.ok(raw.includes("\r\nX-Guarded: safe\r\n"), raw);
          assert.ok(!/Injected/i.test(raw), raw);
          assert.ok(raw.includes("\r\nX-Arr: a1\r\nX-Arr: b1\r\n"), raw);
          assert.ok(!/\r\nX-Empty:/i.test(raw), raw);
          assert.ok(raw.includes("\r\nX-Append: init1\r\nX-Append: app1\r\n"), raw);
          assert.ok(raw.includes("\r\nX-WriteHead: wh1\r\n"), raw);
          assert.equal(single.state.count, 1);
          assert.equal(guarded.state.count, 1);
          assert.equal(arrA.state.count, 1);
          assert.equal(arrB.state.count, 1);
          assert.equal(appFirst.state.count, 1);
          assert.equal(appSecond.state.count, 1);
          assert.equal(whProg.state.count, 1);

          // ClientRequest setHeader / appendHeader / options.headers also convert once.
          const cOpt = stateful("opt1", "opt2");
          const cSet = stateful("cset1", "cset2");
          const cApp = stateful("capp1", "capp2");
          await new Promise((resolve, reject) => {
            const req = http.request(
              { host: "127.0.0.1", port, path: "/client", headers: { "X-Opt": cOpt.value } },
              (res) => { res.resume(); res.on("end", resolve); },
            );
            req.setHeader("X-Client", cSet.value);
            req.appendHeader("X-Client", cApp.value);
            assert.strictEqual(req.getHeader("x-opt"), cOpt.value);
            assert.deepStrictEqual(req.getHeader("x-client"), [cSet.value, cApp.value]);
            req.on("error", reject);
            req.end();
          });
          assert.equal(receivedClientHeaders["x-opt"], "opt1");
          assert.equal(receivedClientHeaders["x-client"], "cset1, capp1");
          assert.equal(cOpt.state.count, 1);
          assert.equal(cSet.state.count, 1);
          assert.equal(cApp.state.count, 1);
        } finally {
          server.close();
        }
    "#);
}

#[test]
fn shrinking_header_array_during_conversion_emits_dense_wire_fields() {
    run(r#"
        import assert from "node:assert/strict";
        import http from "node:http";
        import net from "node:net";

        const exchange = (port, path = "/") => new Promise((resolve, reject) => {
          let data = "";
          const socket = net.connect(port, "127.0.0.1", () =>
            socket.write(`GET ${path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n`));
          socket.on("data", chunk => { data += chunk; });
          socket.on("close", () => resolve(data)).on("error", reject);
        });

        let clientShrinkValues = null;
        let handlerError = null;
        const server = http.createServer((req, res) => {
          try {
            if (req.url === "/client") {
              clientShrinkValues = [];
              for (let i = 0; i < req.rawHeaders.length; i += 2) {
                if (req.rawHeaders[i].toLowerCase() === "x-client-shrink") {
                  clientShrinkValues.push(req.rawHeaders[i + 1]);
                }
              }
              res.end("ok");
              return;
            }
            const values = [
              { toString() { values.length = 1; return "first"; } },
              "second",
            ];
            res.setHeader("X-Test", values);
            res.end("ok");
          } catch (err) {
            handlerError = err;
            res.end("err");
          }
        });

        await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
        try {
          const { port } = server.address();
          const raw = await exchange(port, "/");
          if (handlerError) throw handlerError;
          const head = raw.split("\r\n\r\n")[0];
          const xTestLines = head
            .split("\r\n")
            .filter((line) => /^x-test:/i.test(line));
          assert.deepStrictEqual(xTestLines, ["X-Test: first"], raw);

          await new Promise((resolve, reject) => {
            const req = http.request(
              { host: "127.0.0.1", port, path: "/client" },
              (res) => { res.resume(); res.on("end", resolve); },
            );
            const cValues = [
              { toString() { cValues.length = 1; return "cfirst"; } },
              "csecond",
            ];
            req.setHeader("X-Client-Shrink", cValues);
            req.on("error", reject);
            req.end();
          });
          assert.deepStrictEqual(clientShrinkValues, ["cfirst"]);
        } finally {
          server.close();
        }
    "#);
}

#[test]
fn mutating_exposed_header_record_does_not_alter_wire_values() {
    let source = r#"
        import assert from "node:assert/strict";
        import http from "node:http";
        import net from "node:net";

        const exchange = (port, path = "/") => new Promise((resolve, reject) => {
          let data = "";
          const socket = net.connect(port, "127.0.0.1", () =>
            socket.write(`GET ${path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n`));
          socket.on("data", chunk => { data += chunk; });
          socket.on("close", () => resolve(data)).on("error", reject);
        });

        let clientRawHeaders = null;
        let handlerError = null;
        let manualNameReads = 0;
        let manualValueReads = 0;
        const server = http.createServer((req, res) => {
          try {
            if (req.url === "/client") {
              clientRawHeaders = req.rawHeaders.slice();
              res.end("ok");
              return;
            }
            // ServerResponse: setHeader + mutate exposed record fields.
            res.setHeader("X-A", "first");
            const recA = res._headers.get("x-a");
            assert.strictEqual(Object.hasOwn(recA, "texts"), false);
            recA.texts = ["changed"];
            recA.value = "changed\r\nInjected: yes";
            recA.name = "X-Mutated";

            // ServerResponse: appendHeader after mutating exposed record.
            res.setHeader("X-B", "b1");
            const recB = res._headers.get("x-b");
            assert.strictEqual(Object.hasOwn(recB, "texts"), false);
            recB.texts = ["wrong1"];
            recB.value = "wrong1";
            recB.name = "X-Mutated-B";
            res.appendHeader("X-B", "b2");
            recB.texts = ["wrong2"];
            recB.value = "wrong2";

            // Fallback when a raw record is inserted directly into _headers:
            // entry.name and entry.value must each be read once.
            res._headers.set("x-manual", {
              get name() {
                manualNameReads += 1;
                return manualNameReads === 1 ? "X-Manual" : "bad name";
              },
              get value() {
                manualValueReads += 1;
                return manualValueReads === 1 ? "manual-ok" : "bad\r\nInjected: yes";
              },
            });

            res.end("ok");
          } catch (err) {
            handlerError = err;
            res.end("err");
          }
        });

        let upgradeRawRequest = "";
        const upgradeServer = net.createServer((socket) => {
          socket.on("data", (chunk) => {
            upgradeRawRequest += chunk.toString("latin1");
            if (upgradeRawRequest.includes("\r\n\r\n")) {
              socket.write("HTTP/1.1 101 Switching Protocols\r\nUpgrade: custom\r\nConnection: Upgrade\r\n\r\n");
              socket.end();
            }
          });
        });

        await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
        await new Promise((resolve) => upgradeServer.listen(0, "127.0.0.1", resolve));
        try {
          const { port } = server.address();
          const raw = await exchange(port, "/");
          if (handlerError) throw handlerError;
          assert.strictEqual(manualNameReads, 1);
          assert.strictEqual(manualValueReads, 1);
          assert.ok(raw.includes("\r\nX-A: first\r\n"), raw);
          assert.ok(raw.includes("\r\nX-B: b1\r\nX-B: b2\r\n"), raw);
          assert.ok(raw.includes("\r\nX-Manual: manual-ok\r\n"), raw);
          assert.ok(!/changed|wrong|Injected|X-Mutated|bad name/i.test(raw), raw);

          // ClientRequest _send path: mutate exposed records after setHeader / appendHeader.
          let clientManualNameReads = 0;
          let clientManualValueReads = 0;
          await new Promise((resolve, reject) => {
            const req = http.request(
              { host: "127.0.0.1", port, path: "/client" },
              (res) => { res.resume(); res.on("end", resolve); },
            );
            req.setHeader("X-CA", "cfirst");
            const recCA = req._headers.get("x-ca");
            assert.strictEqual(Object.hasOwn(recCA, "texts"), false);
            recCA.texts = ["changed"];
            recCA.value = "changed";
            recCA.name = "X-CMutated";

            req.setHeader("X-CB", "cb1");
            const recCB = req._headers.get("x-cb");
            recCB.texts = ["wrong"];
            recCB.value = "wrong";
            recCB.name = "X-CMutated-B";
            req.appendHeader("X-CB", "cb2");
            recCB.texts = ["wrong2"];
            recCB.value = "wrong2";

            req._headers.set("x-cmanual", {
              get name() {
                clientManualNameReads += 1;
                return clientManualNameReads === 1 ? "X-CManual" : "bad name";
              },
              get value() {
                clientManualValueReads += 1;
                return clientManualValueReads === 1 ? "cmanual-ok" : "bad\r\nInjected: yes";
              },
            });

            req.on("error", reject);
            req.end();
          });
          assert.strictEqual(clientManualNameReads, 1);
          assert.strictEqual(clientManualValueReads, 1);
          const seen = [];
          for (let i = 0; i < clientRawHeaders.length; i += 2) {
            seen.push(`${clientRawHeaders[i].toLowerCase()}: ${clientRawHeaders[i + 1]}`);
          }
          assert.ok(seen.includes("x-ca: cfirst"), JSON.stringify(seen));
          assert.ok(
            seen.includes("x-cb: cb1, cb2") || (seen.includes("x-cb: cb1") && seen.includes("x-cb: cb2")),
            JSON.stringify(seen),
          );
          assert.ok(seen.includes("x-cmanual: cmanual-ok"), JSON.stringify(seen));
          assert.ok(!seen.some((h) => /changed|wrong|x-cmutated|bad name/i.test(h)), JSON.stringify(seen));

          // ClientRequest _sendUpgrade path: mutate exposed record after setHeader.
          const upPort = upgradeServer.address().port;
          let upManualNameReads = 0;
          let upManualValueReads = 0;
          await new Promise((resolve, reject) => {
            const req = http.request({
              host: "127.0.0.1",
              port: upPort,
              path: "/up",
              headers: { Connection: "Upgrade", Upgrade: "custom" },
            });
            req.setHeader("X-Up", "ufirst");
            const recUp = req._headers.get("x-up");
            assert.strictEqual(Object.hasOwn(recUp, "texts"), false);
            recUp.texts = ["changed\r\nInjected: yes"];
            recUp.value = "changed\r\nInjected: yes";
            recUp.name = "X-UpMutated";
            req._headers.set("x-upmanual", {
              get name() {
                upManualNameReads += 1;
                return upManualNameReads === 1 ? "X-UpManual" : "bad name";
              },
              get value() {
                upManualValueReads += 1;
                return upManualValueReads === 1 ? "upmanual-ok" : "bad\r\nInjected: yes";
              },
            });
            req.on("upgrade", (_res, socket) => { socket.destroy(); resolve(); });
            req.on("error", reject);
            req.end();
          });
          assert.strictEqual(upManualNameReads, 1);
          assert.strictEqual(upManualValueReads, 1);
          assert.ok(upgradeRawRequest.includes("\r\nX-Up: ufirst\r\n"), upgradeRawRequest);
          assert.ok(upgradeRawRequest.includes("\r\nX-UpManual: upmanual-ok\r\n"), upgradeRawRequest);
          assert.ok(!/changed|Injected|X-UpMutated|bad name/i.test(upgradeRawRequest), upgradeRawRequest);

          // Manually inserted invalid _headers record must still be rejected on send.
          const badRes = new http.ServerResponse({});
          badRes._headers.set("x-bad", { name: "X-Bad", value: "bad\r\nInjected: yes" });
          assert.throws(() => badRes.appendHeader("X-Bad", "ok"), { code: "ERR_INVALID_CHAR" });
        } finally {
          server.close();
          upgradeServer.close();
        }
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        Runtime::with_tier(Some(tier))
            .eval_module(source, "header_record_mutation.mjs")
            .unwrap_or_else(|error| panic!("header record mutation in {tier:?}: {error:?}"));
    }
}
