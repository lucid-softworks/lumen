use lumen_runtime::Runtime;

#[test]
fn direct_write_head_headers_stay_off_the_progressive_cache() {
    Runtime::new()
        .eval_module(
            include_str!("fixtures/http_write_head_cache.mjs"),
            "http_write_head_cache.mjs",
        )
        .unwrap();
}

#[test]
fn direct_write_head_preserves_private_pre_send_hook_additions() {
    Runtime::new()
        .eval_module(
            r#"
            import assert from "node:assert";
            import http from "node:http";

            const server = http.createServer((req, res) => {
                res.once("__writeHead", () => {
                    res.setHeader("X-Hook", "added");
                    res.setHeader("x-override", "changed");
                });
                res.writeHead(200, { "X-Direct": "kept", "X-Override": "original" });
                assert.strictEqual(res.getHeader("X-Direct"), undefined);
                assert.strictEqual(res.getHeader("X-Hook"), "added");
                res.end();
            });
            await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
            try {
                const headers = await new Promise((resolve, reject) => {
                    http.get({ host: "127.0.0.1", port: server.address().port }, res => {
                        res.on("end", () => resolve(res.headers));
                        res.resume();
                    }).on("error", reject);
                });
                assert.strictEqual(headers["x-direct"], "kept");
                assert.strictEqual(headers["x-hook"], "added");
                assert.strictEqual(headers["x-override"], "changed");
            } finally { server.close(); }
            "#,
            "http_write_head_hook.mjs",
        )
        .unwrap();
}

#[test]
fn direct_write_head_validates_exactly_the_serialized_values() {
    Runtime::new()
        .eval_module(
            include_str!("fixtures/http_write_head_coercion.mjs"),
            "http_write_head_coercion.mjs",
        )
        .unwrap();
}
