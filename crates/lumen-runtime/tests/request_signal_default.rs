use lumen_runtime::Runtime;

#[test]
fn request_without_signal_has_a_fresh_abort_signal() {
    Runtime::new()
        .eval_module(
            r#"
            const url = "http://localhost/";
            const request = new Request(url);
            const controller = new AbortController();
            const source = new Request(url, { signal: controller.signal });
            const requests = [
                request,
                new Request(url),
                new Request(url, { signal: undefined }),
                new Request(url, { signal: null }),
                new Request(request),
                request.clone(),
                new Request(source, { signal: null }),
            ];
            const signals = requests.map(r => r.signal);
            let abortCalls = 0;
            for (let i = 0; i < signals.length; i++) {
                const signal = signals[i];
                if (!(signal instanceof AbortSignal) || signal.aborted ||
                    signal.reason !== undefined || requests[i].signal !== signal) {
                    throw Error("missing or invalid default signal at " + i);
                }
                signal.throwIfAborted();
                signal.addEventListener("abort", () => abortCalls++);
            }
            if (new Set(signals).size !== signals.length) throw Error("shared default signal");
            controller.abort(42);
            if (source.signal.reason !== 42 || abortCalls !== 0 || signals.some(signal => signal.aborted)) {
                throw Error("null signal failed to clear cancellation source");
            }
            "#,
            "request_signal_default.mjs",
        )
        .unwrap();
}

#[test]
fn bun_server_requests_have_distinct_abort_signals() {
    Runtime::new()
        .eval_module(
            r#"
            const seen = new Set();
            const server = Bun.serve({
                hostname: "127.0.0.1",
                port: 0,
                fetch(request) {
                    const { signal } = request;
                    if (!(signal instanceof AbortSignal) || signal.aborted ||
                        signal.reason !== undefined || seen.has(signal)) {
                        throw Error("missing, aborted or shared incoming signal");
                    }
                    seen.add(signal);
                    const listener = () => {};
                    signal.addEventListener("abort", listener);
                    signal.removeEventListener("abort", listener);
                    return new Response("ok");
                }
            });
            try {
                for (let i = 0; i < 2; i++) {
                    const response = await fetch(server.url.href);
                    if (response.status !== 200 || await response.text() !== "ok") {
                        throw Error("unexpected response status: " + response.status);
                    }
                }
                if (seen.size !== 2) throw Error("both incoming requests must have a signal");
            } finally {
                await server.stop();
            }
            "#,
            "bun_request_signal.mjs",
        )
        .unwrap();
}
