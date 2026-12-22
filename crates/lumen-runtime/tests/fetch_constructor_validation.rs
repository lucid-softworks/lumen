use lumen_runtime::Runtime;

#[test]
fn fetch_constructor_validation() {
    Runtime::new()
        .eval_module(
            r#"
            function rejects(fn, type = TypeError) {
                try { fn(); } catch (error) {
                    if (error instanceof type) return;
                    throw error;
                }
                throw Error("constructor unexpectedly succeeded");
            }
            const url = "http://localhost/";
            const request = new Request(url);
            for (const method of ["CONNECT", "trace", "TrAcK"]) {
                rejects(() => new Request(url, { method }));
                rejects(() => new Request(request, { method }));
            }
            for (const status of [204, 205, 304]) {
                rejects(() => new Response("", { status }));
                rejects(() => new Response(new ReadableStream(), { status }));
                new Response(null, { status }).clone();
            }
            rejects(() => new Response("x", { status: 101 }), RangeError);
            for (const statusText of ["a\r\nb", "a\0", "\x7f", "\u0100"]) {
                rejects(() => new Response(null, { statusText }));
            }
            new Response("ok", { statusText: "OK\t\xff" });
            "#,
            "fetch_constructor_validation.mjs",
        )
        .unwrap();
}
