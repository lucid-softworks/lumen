use lumen_runtime::Runtime;

#[test]
fn raw_header_order_survives_http_bridge() {
    Runtime::new()
        .eval_module(
            include_str!("fixtures/http_raw_header_order.mjs"),
            "http_raw_header_order.mjs",
        )
        .unwrap();
}

#[test]
fn wire_order_is_separate_from_public_header_iteration() {
    Runtime::new()
        .eval_module(
            r#"
            import http from "node:http";
            import assert from "node:assert/strict";

            const server = Lumen.serve(() => {
                const response = new Response(null, { headers: [
                    ["X-B", "1"], ["X-A", "2"], ["x-b", "3"], ["X-C", "4"]
                ] });
                const headers = response.headers;
                headers.set("x-B", "new");
                headers.delete("x-a");
                headers.append("X-A", "last");
                assert.deepEqual([...headers], [["x-a", "last"], ["x-b", "new"], ["x-c", "4"]]);
                return response;
            }, { hostname: "127.0.0.1", port: 0 });
            try {
                const response = await new Promise((resolve, reject) => {
                    http.get({ host: "127.0.0.1", port: server.port, headers: { Connection: "close" } },
                        res => res.resume().on("end", () => resolve(res))).on("error", reject);
                });
                const fields = response.rawHeaders.flatMap((name, i) =>
                    i % 2 === 0 && /^x-/i.test(name) ? [name, response.rawHeaders[i + 1]] : []);
                assert.deepEqual(fields, ["x-B", "new", "X-C", "4", "X-A", "last"]);
            } finally {
                await server.shutdown();
            }

            const raw = ["X-A", "1", "X-B", "2", "x-a", "3"];
            const dispatcher = {
                dispatch(options, handler) {
                    handler.onConnect(() => {});
                    handler.onHeaders(200, raw, () => {}, "OK");
                    handler.onComplete();
                }
            };
            const dispatched = await fetch("http://example.invalid", { dispatcher });
            assert.deepEqual(dispatched.headers._wirePairs(), [["X-A", "1"], ["X-B", "2"], ["x-a", "3"]]);
            assert.deepEqual([...dispatched.headers], [["x-a", "1, 3"], ["x-b", "2"]]);
            const copy = dispatched.headers._wirePairs();
            copy[0][1] = "changed";
            assert.equal(dispatched.headers._wirePairs()[0][1], "1");
            "#,
            "http_web_header_order.mjs",
        )
        .unwrap();
}
