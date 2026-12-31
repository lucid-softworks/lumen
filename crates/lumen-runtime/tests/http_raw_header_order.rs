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

#[test]
fn served_headers_preserve_wire_values_and_support_mutation() {
    Runtime::new()
        .eval_module(
            r#"
            import assert from "node:assert/strict";
            import net from "node:net";
            let received;
            const server = Lumen.serve(request => {
                received = request.headers;
                return new Response("ok");
            }, { hostname: "127.0.0.1", port: 0 });
            try {
                await new Promise((resolve, reject) => {
                    const client = net.connect(server.port, "127.0.0.1", () => client.write(
                        "GET / HTTP/1.1\r\nHost: localhost\r\n" +
                        "X-A:\t one \t\r\nCookie: a=1\r\nx-a: two\r\nCookie: b=2\r\n" +
                        "Connection: close\r\n\r\n"));
                    client.on("error", reject).on("close", resolve).resume();
                });
                assert.equal(received.get("X-A"), "one, two");
                assert.equal(received.get("cookie"), "a=1; b=2");
                assert.deepEqual(received._wirePairs().slice(1, -1), [
                    ["X-A", "one"], ["Cookie", "a=1"], ["x-a", "two"], ["Cookie", "b=2"]
                ]);
                received.set("X-A", "updated");
                received.delete("cookie");
                received.append("x-a", "again");
                assert.equal(received.get("x-a"), "updated, again");
                assert.equal(received.has("Cookie"), false);
            } finally {
                await server.shutdown();
            }
            "#,
            "served_headers.mjs",
        )
        .unwrap();
}

#[test]
fn response_serialization_preserves_header_snapshots_and_overrides() {
    Runtime::new()
        .eval_module(
            r#"
            import assert from "node:assert/strict";
            let calls = 0;
            const server = Lumen.serve(request => {
                const response = new Response("ok", { headers: { "X-Origin": "original" } });
                const headers = response.headers;
                const snapshot = headers._wirePairs();
                snapshot[0][1] = "changed";
                if (request.url.endsWith("/override")) {
                    const serialize = headers._wirePairs;
                    headers._wirePairs = function () {
                        assert.equal(this, headers);
                        calls++;
                        return [...serialize.call(this), ["X-Extra", "custom"]];
                    };
                }
                return response;
            }, {hostname: "127.0.0.1", port: 0});
            try {
                for (const path of ["/plain", "/override"]) {
                    const result = await fetch("http://127.0.0.1:" + server.port + path);
                    assert.equal(result.headers.get("x-origin"), "original");
                    assert.equal(result.headers.get("x-extra"), path === "/plain" ? null : "custom");
                    assert.equal(await result.text(), "ok");
                }
                assert.equal(calls, 1);
            } finally {
                await server.shutdown();
            }
            "#,
            "served_header_snapshot.mjs",
        )
        .unwrap();
}
