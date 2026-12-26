use lumen_runtime::Runtime;

#[test]
fn outgoing_header_methods_and_distinct_fields() {
    Runtime::new()
        .eval_module(
            r#"
            import http from "node:http";
            import assert from "node:assert";
            const server = http.createServer((req, res) => {
                const names = req.headersDistinct["x-in"];
                const staging = new http.OutgoingMessage();
                staging.setHeaders(new Headers({"x-count": names.join("|")}));
                res.writeHead(200, [["X-T", "1"], ["X-T", "2"], ["X-Count", staging.getHeader("x-count")]]);
                res.end();
            });
            await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
            try {
                const headers = await new Promise((resolve, reject) => {
                    const req = http.request({host: "127.0.0.1", port: server.address().port}, res => {
                        res.on("end", () => resolve(res.headers));
                        res.resume();
                    });
                    req.on("error", reject);
                    assert.strictEqual(req.setHeaders(new Map([["x-in", "one"]])), req);
                    assert.strictEqual(req.appendHeader("X-In", "two"), req);
                    assert.deepStrictEqual(req.getHeader("x-in"), ["one", "two"]);
                    req.setHeader("x-in", "one, two");
                    req.end();
                });
                assert.strictEqual(headers["x-t"], "1, 2");
                assert.strictEqual(headers["x-count"], "one, two");
            } finally { server.close(); }
            const out = new http.ServerResponse({ method: "GET" });
            assert.strictEqual(out.setHeaders(new Map([["x", "1"]])), out);
            assert.strictEqual(out.getHeader("x"), "1");
            assert.throws(() => out.setHeaders({}), { code: "ERR_INVALID_ARG_TYPE" });
            assert.throws(() => out.appendHeader("bad name", "x"), { code: "ERR_INVALID_HTTP_TOKEN" });
            "#,
            "http_header_methods.mjs",
        )
        .unwrap();
}
