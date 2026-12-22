use lumen_runtime::Runtime;

#[test]
fn request_signal_must_be_an_abort_signal() {
    Runtime::new()
        .eval_module(
            r#"
            const url = "http://localhost/";
            const { signal } = new AbortController();
            const request = new Request(url, { signal });
            for (const input of [url, request]) {
                const uninitialized = Object.create(AbortSignal.prototype);
                for (const invalid of [{}, { aborted: false }, uninitialized, "signal", 1, false, "", 0]) {
                    let error;
                    try { new Request(input, { signal: invalid }); } catch (e) { error = e; }
                    if (!(error instanceof TypeError)) throw Error(`accepted ${typeof invalid} ${String(invalid)}`);
                }
            }
            const rejected = await fetch(url, { signal: {} }).then(() => false, (e) => e instanceof TypeError);
            if (!rejected) throw Error("fetch accepted an invalid signal");

            if (request.signal !== signal) throw Error("signal lost");
            if (new Request(request).signal !== signal) throw Error("signal not inherited");
            if (new Request(request, { signal: undefined }).signal !== signal) throw Error("undefined");
            // null drops the signal of the source request.
            if (new Request(request, { signal: null }).signal === signal) throw Error("null");

            // Every way to create a signal is accepted.
            for (const valid of [AbortSignal.abort(), AbortSignal.timeout(1), AbortSignal.any([signal])]) {
                if (new Request(url, { signal: valid }).signal !== valid) throw Error("valid signal");
            }
            "#,
            "request_signal_validation.mjs",
        )
        .unwrap();
}
