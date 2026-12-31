use lumen_runtime::Runtime;

#[test]
fn served_request_inherits_fetch_defaults_and_can_be_cloned() {
    Runtime::new()
        .eval_module(
            r#"
            import assert from "node:assert/strict";
            const server = Lumen.serve(async request => {
                assert.ok(request instanceof Request);
                const reference = new Request(request.url, {method: request.method});
                for (const key of ["mode", "credentials", "integrity", "cache", "redirect", "bodyUsed", "duplex"]) {
                    assert.equal(request[key], reference[key], key);
                }
                assert.equal(request.headers.get("X-Example"), "test");
                const copy = request.clone();
                assert.equal(copy.url, request.url);
                assert.equal(copy.signal.aborted, false);
                assert.equal(await copy.text(), await request.text());
                return new Response(request.method + ":" + request.url);
            }, { hostname: "127.0.0.1", port: 0 });
            try {
                const url = "http://127.0.0.1:" + server.port + "/path?query=1";
                for (const method of ["GET", "POST"]) {
                    const result = await fetch(url, {
                        method, headers: { "X-Example": "test" },
                        body: method === "POST" ? "payload" : undefined
                    });
                    assert.equal(await result.text(), method + ":" + url);
                }
            } finally { await server.shutdown(); }
            "#,
            "served_request.mjs",
        )
        .unwrap();
}

#[test]
fn served_requests_keep_resource_identity_when_hooks_start_late() {
    Runtime::new()
        .eval_module(
            r#"
            import assert from "node:assert/strict";
            import { AsyncResource, AsyncLocalStorage, executionAsyncId, executionAsyncResource, createHook }
                from "node:async_hooks";
            const storage = new AsyncLocalStorage();
            const calls = [];
            const observed = [];
            const hook = createHook({ init(id, type) { observed.push(type); } });
            const server = Lumen.serve(request => {
                const resource = executionAsyncResource();
                calls.push([resource instanceof AsyncResource, resource.asyncId(), executionAsyncId()]);
                const value = request.headers.get("x-counter");
                return storage.run(value, async () => {
                    await Promise.resolve();
                    return new Response(storage.getStore());
                });
            }, { hostname: "127.0.0.1", port: 0 });
            try {
                for (let i = 0; i < 3; i++) {
                    if (i === 1) hook.enable();
                    if (i === 2) hook.disable();
                    const result = await fetch("http://127.0.0.1:" + server.port, {
                        headers: { "x-counter": String(i), "connection": "keep-alive" }
                    });
                    assert.equal(await result.text(), String(i));
                }
                assert.equal(calls.length, 3);
                for (const [valid, id, current] of calls) {
                    assert.ok(valid);
                    assert.equal(id, current);
                }
                assert.equal(new Set(calls.map(call => call[1])).size, 3);
                assert.ok(observed.includes("WRITEWRAP"));
            } finally {
                hook.disable();
                await server.shutdown();
            }
            "#,
            "server_async_resources.mjs",
        )
        .unwrap();
}
