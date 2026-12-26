use lumen_runtime::Runtime;

#[test]
fn duplicate_headers_use_the_field_specific_separator() {
    Runtime::new()
        .eval_module(
            r#"
            import assert from "node:assert";
            import http from "node:http";
            import net from "node:net";

            const h = new Headers([["cookie", "a"], ["Cookie", "b"]]);
            assert.strictEqual(h.get("cookie"), "a; b");
            h.append("user-agent", "one");
            h.append("User-Agent", "two");
            assert.strictEqual(h.get("user-agent"), "one, two");

            let received;
            const server = http.createServer((req, res) => {
                received = req;
                res.end();
            });
            await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
            try {
                await new Promise((resolve, reject) => {
                    const c = net.connect(server.address().port, "127.0.0.1", () => c.write(
                        "GET / HTTP/1.1\r\nHost: x\r\nCookie: a=1\r\nCookie: b=2\r\n" +
                        "User-Agent: one, two\r\nUser-Agent: three\r\nConnection: close\r\n\r\n"));
                    c.on("error", reject);
                    c.on("close", resolve);
                    c.resume();
                });
                assert.strictEqual(received.headers.cookie, "a=1; b=2");
                assert.strictEqual(received.headers["user-agent"], "one, two");
                assert.deepStrictEqual(received.headersDistinct["user-agent"], ["one, two", "three"]);
            } finally { server.close(); }

            const raw = net.createServer(c => c.once("data", () => c.end(
                "HTTP/1.1 200 OK\r\nLocation: /a,b\r\nLocation: /c\r\n" +
                "X-Test: a\r\nX-Test: b\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")));
            await new Promise(resolve => raw.listen(0, "127.0.0.1", resolve));
            try {
                for (const joinDuplicateHeaders of [false, true]) {
                    const response = await new Promise((resolve, reject) => {
                        http.get({host: "127.0.0.1", port: raw.address().port, joinDuplicateHeaders}, res => {
                            res.on("end", () => resolve(res));
                            res.resume();
                        }).on("error", reject);
                    });
                    assert.strictEqual(response.headers.location, joinDuplicateHeaders ? "/a,b, /c" : "/a,b");
                    assert.deepStrictEqual(response.headersDistinct.location, ["/a,b", "/c"]);
                    assert.strictEqual(response.headers["x-test"], "a, b");
                }
            } finally { raw.close(); }
            "#,
            "http_duplicate_headers.mjs",
        )
        .unwrap();
}
