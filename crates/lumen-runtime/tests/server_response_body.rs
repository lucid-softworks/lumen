use lumen_runtime::Runtime;

#[test]
fn serve_consumes_buffered_bodies_once_and_preserves_async_and_custom_readers() {
    Runtime::new()
        .eval_module(
            r#"
            import assert from "node:assert/strict";
            let response;
            const server = Lumen.serve(() => response, { hostname: "127.0.0.1", port: 0 });
            const read = async () => (await fetch("http://127.0.0.1:" + server.port)).text();
            try {
                response = new Response("hello");
                const stream = response.body;
                assert.equal(await read(), "hello");
                assert.equal(response.bodyUsed, true);
                assert.equal(stream.locked, true);
                assert.equal(await read(), "");

                response = new Response("locked");
                const lock = response.body.getReader();
                assert.equal(await read(), "");
                assert.equal(response.bodyUsed, false);
                lock.releaseLock();
                assert.equal(await read(), "locked");

                response = new Response(new ReadableStream({
                    start(c) {
                        setTimeout(() => { c.enqueue(Uint8Array.of(65)); c.close(); }, 10);
                    }
                }));
                assert.equal(await read(), "A");
                assert.equal(response.bodyUsed, true);

                for (const key of ["bytes", "_consume"]) {
                    response = new Response("original");
                    let reads = 0;
                    Object.defineProperty(response, key, {
                        get() {
                            reads++;
                            return async function () {
                                assert.equal(this, response);
                                return Uint8Array.of(66);
                            };
                        }
                    });
                    assert.equal(await read(), "B");
                    assert.equal(reads, 1);
                }
            } finally {
                await server.shutdown();
            }
            "#,
            "server_response_body.mjs",
        )
        .unwrap();
}
