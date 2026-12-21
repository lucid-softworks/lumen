use lumen_runtime::{Runtime, Value};

#[test]
fn serve_sends_a_generic_500_when_error_handler_cannot_respond() {
    let mut runtime = Runtime::new();
    let mut module = runtime
        .eval_module(
            r#"
            const result = [];
            const handler = () => { throw new Error("example application error"); };
            for (const onError of [
                () => undefined,
                () => { throw new Error("example recovery error"); },
                () => Response.error(),
                () => new Response("recovered", { status: 503 }),
            ]) {
                const server = Lumen.serve(handler, { hostname: "127.0.0.1", port: 0, onError });
                const controller = new AbortController();
                const deadline = setTimeout(() => controller.abort(), 10000);
                try {
                    const url = "http://127.0.0.1:" + server.port + "/";
                    const resp = await fetch(url, { signal: controller.signal });
                    result.push(resp.status + ":" + await resp.text());
                } finally {
                    clearTimeout(deadline);
                    await server.shutdown();
                }
            }
            export default result.join("|");
            "#,
            "serve-error-response.mjs",
        )
        .unwrap();
    assert!(
        matches!(module.get("default").unwrap(), Value::Str(s)
            if &*s == "500:Internal Server Error|500:Internal Server Error|500:Internal Server Error|503:recovered")
    );
}
