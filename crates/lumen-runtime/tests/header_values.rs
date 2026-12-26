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
          if (!/\r\nx-test: one\r\nx-test: two\r\n/.test(text) || /old/.test(text)) {
            throw Error(JSON.stringify(text));
          }
        } finally {
          server.close();
        }
    "#);
}
