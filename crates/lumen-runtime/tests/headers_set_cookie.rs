use lumen_runtime::Runtime;

fn run(source: &str) {
    Runtime::new()
        .eval_module(source, "headers_set_cookie.mjs")
        .unwrap();
}

#[test]
fn headers_keep_each_set_cookie_value() {
    run(r#"
        const equal = (actual, expected, label) => {
          [actual, expected] = [JSON.stringify(actual), JSON.stringify(expected)];
          if (actual !== expected) throw Error(`${label}: ${actual} is not ${expected}`);
        };
        const dated = "a=1; Expires=Wed, 21 Oct 2026 07:28:00 GMT";
        const pairs = [["Set-Cookie", dated], ["x", "1"], ["set-cookie", "b=2"], ["X", "2"]];
        const cookies = [dated, "b=2"];

        const headers = new Headers(pairs);
        equal([...headers], [["set-cookie", dated], ["set-cookie", "b=2"], ["x", "1, 2"]], "entries");
        equal([...headers.keys()], ["set-cookie", "set-cookie", "x"], "keys");
        equal([...headers.values()], [dated, "b=2", "1, 2"], "values");
        const seen = [];
        headers.forEach((value, name) => seen.push([name, value]));
        equal(seen, [...headers], "forEach");
        equal(headers.get("SET-COOKIE"), `${dated}, b=2`, "get");
        equal(headers.getSetCookie(), cookies, "getSetCookie");
        headers.getSetCookie().push("changed");
        equal(headers.getSetCookie(), cookies, "getSetCookie copy");

        const copy = new Headers(headers);
        copy.append("set-cookie", "c=3");
        equal([headers.getSetCookie().length, copy.getSetCookie().length], [2, 3], "independent copy");
        copy.set("Set-Cookie", "d=4");
        equal([copy.getSetCookie(), copy.get("set-cookie")], [["d=4"], "d=4"], "set");
        copy.append("set-cookie", "e=5");
        equal(copy.getSetCookie(), ["d=4", "e=5"], "append after set");
        copy.delete("set-cookie");
        equal([copy.has("set-cookie"), copy.getSetCookie(), [...copy]], [false, [], [["x", "1, 2"]]], "delete");

        equal(new Headers({ "set-cookie": "a=1, b=2" }).getSetCookie(), ["a=1, b=2"], "record");
        equal(new Headers({ "set-cookie": "a", "Set-Cookie": "b" }).getSetCookie(), ["a", "b"], "record names");
        equal([...new Headers([["set-cookie2", "a"], ["set-cookie2", "b"]])], [["set-cookie2", "a, b"]], "set-cookie2");

        const request = new Request("http://localhost/", { headers: pairs });
        const response = new Response("body", { headers: pairs });
        for (const owner of [request, new Request(request), request.clone(),
                             response, response.clone(), Response.json({}, { headers: pairs })]) {
          equal(owner.headers.getSetCookie(), cookies, owner.constructor.name);
        }
    "#);
}

#[test]
fn cookie_iteration_tracks_live_positions() {
    run(r#"
        import assert from "node:assert";
        const h = new Headers([["set-cookie", "a=1"], ["set-cookie", "b=2"], ["z", "last"]]);
        const values = h.values();
        assert.strictEqual(values.next().value, "a=1");
        h.append("Set-Cookie", "c=3");
        assert.deepStrictEqual([...values], ["b=2", "c=3", "last"]);

        const entries = h.entries();
        assert.deepStrictEqual(entries.next().value, ["set-cookie", "a=1"]);
        h.set("Set-Cookie", "replacement");
        assert.deepStrictEqual([...entries], [["z", "last"]]);

        h.append("set-cookie", "second");
        const keys = h.keys();
        assert.strictEqual(keys.next().value, "set-cookie");
        h.delete("set-cookie");
        assert.strictEqual(keys.next().done, true);
    "#);
}

#[test]
fn http_messages_keep_each_set_cookie_field() {
    run(r#"
        import http from "node:http";
        const equal = (actual, expected, label) => {
          [actual, expected] = [JSON.stringify(actual), JSON.stringify(expected)];
          if (actual !== expected) throw Error(`${label}: ${actual} is not ${expected}`);
        };
        const fields = (raw) => raw.filter((_, i) => i % 2 && raw[i - 1].toLowerCase() === "set-cookie");
        const get = (options) => new Promise((resolve, reject) => {
          http.get(options, (message) => message.resume().on("end", () => resolve(message))).on("error", reject);
        });
        let seen;
        const server = http.createServer((request, response) => {
          seen = [request.headers["set-cookie"], fields(request.rawHeaders)];
          response.setHeader("Vary", ["a", "b"]);
          if (request.url !== "/none") response.appendHeader("Set-Cookie", "a=1");
          if (request.url === "/two") response.appendHeader("Set-Cookie", "b=2");
          response.end("body");
        });
        await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
        // An open server keeps the runtime alive, which would turn a failure into a hang.
        try {
          const { port } = server.address();
          for (const [path, cookies] of [["/none", undefined], ["/one", ["a=1"]], ["/two", ["a=1", "b=2"]]]) {
            const headers = cookies ? { "Set-Cookie": cookies, "X-After": "1" } : {};
            const message = await get({ host: "127.0.0.1", port, path, headers });
            equal(message.headers["set-cookie"], cookies, `${path} response`);
            equal(fields(message.rawHeaders), cookies ?? [], `${path} raw response`);
            equal(message.headers.vary, "a, b", `${path} vary`);
            equal(seen, [cookies, cookies ?? []], `${path} request`);
            const response = await fetch(`http://127.0.0.1:${port}${path}`);
            await response.text();
            equal(response.headers.getSetCookie(), cookies ?? [], `${path} fetch`);
          }
        } finally {
          server.close();
        }
    "#);
}

#[test]
fn write_head_list_keeps_repeated_set_cookie() {
    run(r#"
        import http from "node:http";
        import net from "node:net";
        const lists = {
          "/plain": [undefined, ["Set-Cookie", "a=1", "set-cookie", "b=2"], "a=1|b=2"],
          "/replace": ["old=1", ["Set-Cookie", "a=1", "Set-Cookie", "b=2"], "a=1|b=2"],
          "/arrays": [undefined, ["Set-Cookie", ["a=1", "b=2"], "Set-Cookie", "c=3"], "a=1|b=2|c=3"],
          "/empty": ["old=1", [], "old=1"],
        };
        const server = http.createServer((request, response) => {
          const [earlier, list] = lists[request.url];
          if (earlier) response.setHeader("Set-Cookie", earlier);
          response.writeHead(200, list);
          response.end();
        });
        await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
        // An open server keeps the runtime alive, which would turn a failure into a hang.
        try {
          for (const [path, [, , expected]] of Object.entries(lists)) {
            const text = await new Promise((resolve, reject) => {
              let text = "";
              const socket = net.connect(server.address().port, "127.0.0.1", () =>
                socket.write(`GET ${path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n`));
              socket.on("data", (data) => (text += data)).on("close", () => resolve(text)).on("error", reject);
            });
            const cookies = [...text.matchAll(/^set-cookie: (.*)\r$/gim)].map((match) => match[1]);
            if (cookies.join("|") !== expected) throw Error(`${path}: ${JSON.stringify(text)}`);
          }
        } finally {
          server.close();
        }
    "#);
}

// Answers each connection with `reply(request text)` and records the set-cookie lines it was sent.
const RAW_SERVER: &str = r#"
        import http from "node:http";
        import net from "node:net";
        const sent = [];
        const listen = async (reply) => {
          const server = net.createServer((socket) => socket.once("data", (data) => {
            sent.push(...(data.toString().match(/^set-cookie: .*$/gim) ?? []).map((line) => line.trim().toLowerCase()));
            socket.end(reply(data.toString()));
          }));
          await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
          return server;
        };
"#;

#[test]
fn upgrade_replies_keep_repeated_headers() {
    let body = r#"
        const server = await listen((request) => `HTTP/1.1 ${request.includes("/yes") ? "101 Switching Protocols" : "401 Unauthorized"}\r\n` +
          "Connection: Upgrade\r\nUpgrade: test\r\nSet-Cookie: a=1\r\nX-T: 1\r\nset-cookie: b=2\r\nx-t: 2\r\nConstructor: c\r\n" +
          "Location: /a\r\nLocation: /b\r\nContent-Length: 0\r\n\r\n");
        try {
          for (const [path, expected] of [["/yes", "upgrade"], ["/no", "response"]]) {
            const [event, message] = await new Promise((resolve, reject) => {
              http.get({ host: "127.0.0.1", port: server.address().port, path, headers: { Connection: "Upgrade", Upgrade: "test" } })
                .on("upgrade", (message, socket) => { socket.destroy(); resolve(["upgrade", message]); })
                .on("response", (message) => message.resume().on("end", () => resolve(["response", message])))
                .on("error", reject);
            });
            const { "set-cookie": cookies, "x-t": repeated, constructor, location, "content-length": length } = message.headers;
            const got = JSON.stringify([event, cookies, repeated, constructor, location, length]);
            if (got !== JSON.stringify([expected, ["a=1", "b=2"], "1, 2", "c", "/a", "0"])) throw Error(`${path}: ${got}`);
          }
        } finally {
          server.close();
        }
    "#;
    run(&format!("{RAW_SERVER}{body}"));
}

#[test]
fn upgrade_replies_reject_duplicate_content_length() {
    let body = r#"
        const cases = {
          "/same": ["101 Switching Protocols", "Content-Length: 0\r\nContent-Length: 0\r\n", false],
          "/diff": ["101 Switching Protocols", "Content-Length: 0\r\ncontent-length: 5\r\n", false],
          "/join": ["101 Switching Protocols", "Content-Length: 0\r\nContent-Length: 0\r\n", true],
          "/non101": ["401 Unauthorized", "Content-Length: 0\r\ncontent-length: 0\r\n", false],
        };
        const server = await listen((request) => {
          const path = request.split(" ")[1];
          const [status, cl] = cases[path];
          return `HTTP/1.1 ${status}\r\nConnection: Upgrade\r\nUpgrade: test\r\n${cl}\r\n`;
        });
        try {
          for (const [path, [, , joinDuplicateHeaders]] of Object.entries(cases)) {
            const got = await new Promise((resolve) => {
              http.get({
                host: "127.0.0.1",
                port: server.address().port,
                path,
                joinDuplicateHeaders,
                headers: { Connection: "Upgrade", Upgrade: "test" },
              })
                .on("error", (err) => resolve(["error", err.code, err.reason]))
                .on("upgrade", (_res, socket) => { socket.destroy(); resolve(["upgrade"]); })
                .on("response", (res) => { res.resume().on("end", () => resolve(["response"])); });
            });
            const expected = ["error", "HPE_UNEXPECTED_CONTENT_LENGTH", "Duplicate Content-Length"];
            if (JSON.stringify(got) !== JSON.stringify(expected)) throw Error(`${path}: ${JSON.stringify(got)}`);
          }
        } finally {
          server.close();
        }
    "#;
    run(&format!("{RAW_SERVER}{body}"));
}

#[test]
fn requests_send_set_cookie_like_node() {
    let body = r#"
        const server = await listen((request) => request.startsWith("GET /hop ")
          ? "HTTP/1.1 302 Found\r\nLocation: /end\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
          : "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        const check = (label, ...expected) => {
          const got = sent.splice(0);
          if (got.join("|") !== expected.join("|")) throw Error(`${label}: ${JSON.stringify(got)}`);
        };
        try {
          const { port } = server.address();
          const headers = [["set-cookie", "a=1"], ["Set-Cookie", "b=2"]];
          // fetch() joins the values on one line. The http client gives each one its own line.
          await (await fetch(`http://127.0.0.1:${port}/`, { headers })).text();
          check("fetch", "set-cookie: a=1, b=2");
          await (await fetch(`http://127.0.0.1:${port}/hop`, { headers })).text();
          check("fetch redirect", "set-cookie: a=1, b=2", "set-cookie: a=1, b=2");
          await new Promise((resolve, reject) => {
            http.get({ host: "127.0.0.1", port, headers: { "Set-Cookie": ["a=1", "b=2"] } },
              (message) => message.resume().on("end", resolve)).on("error", reject);
          });
          check("http.get", "set-cookie: a=1", "set-cookie: b=2");
        } finally {
          server.close();
        }
    "#;
    run(&format!("{RAW_SERVER}{body}"));
}

#[test]
fn set_headers_keeps_each_cookie_and_other_repeated_fields() {
    run(r#"
        import http from "node:http";
        const server = http.createServer((request, response) => {
          response.setHeaders(new Headers([["Set-Cookie", "a=1"], ["set-cookie", "b=2"]]));
          response.writeHead(201, ["X-Test", "one", "x-test", "two"]);
          response.end("body");
        });
        await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
        // An open server keeps the runtime alive, which would turn a failure into a hang.
        try {
          const message = await new Promise((resolve, reject) => {
            http.get({ host: "127.0.0.1", port: server.address().port },
              (message) => message.resume().on("end", () => resolve(message))).on("error", reject);
          });
          const cookies = message.headersDistinct["set-cookie"];
          if (cookies.join("|") !== "a=1|b=2" || message.headers["x-test"] !== "one, two") {
            throw Error(JSON.stringify(message.headers));
          }
        } finally {
          server.close();
        }
    "#);
}

#[test]
fn lumen_serve_sends_each_set_cookie_field() {
    run(r#"
        import net from "node:net";
        const headers = [["Set-Cookie", "a=1"], ["set-cookie", "b=2"], ["X-T", "1"], ["x-t", "2"]];
        const server = Lumen.serve((request) => {
          if (!request.url.endsWith("/upgrade")) return new Response("body", { headers });
          // The 101 reply goes out here, so the returned value is ignored.
          Lumen.upgradeWebSocket(request, { headers: new Headers(headers) });
        }, { hostname: "127.0.0.1", port: 0 });
        const handshake = "Connection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\n" +
          "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n";
        // An open server keeps the runtime alive, which would turn a failure into a hang.
        try {
          for (const [path, status, rest] of [["/", "200", "Connection: close\r\n\r\n"], ["/upgrade", "101", handshake]]) {
            const text = await new Promise((resolve, reject) => {
              let text = "";
              const socket = net.connect(server.port, "127.0.0.1", () =>
                socket.write(`GET ${path} HTTP/1.1\r\nHost: x\r\n${rest}`));
              socket.on("data", (data) => {
                text += data;
                if (text.includes("\r\n\r\n")) socket.destroy();
              }).on("close", () => resolve(text)).on("error", reject);
            });
            const values = (name) => [...text.matchAll(new RegExp(`^${name}: (.*)\r$`, "gim"))].map((match) => match[1]);
            const got = JSON.stringify([text.split(" ")[1], values("set-cookie"), values("x-t")]);
            if (got !== JSON.stringify([status, ["a=1", "b=2"], status === "200" ? ["1", "2"] : ["1, 2"]])) throw Error(`${path}: ${got}`);
          }
        } finally {
          await server.shutdown();
        }
    "#);
}
