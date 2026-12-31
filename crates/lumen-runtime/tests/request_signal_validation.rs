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

            // Accept branded signals from each factory, preserving initial abort state and reason.
            for (const valid of [signal, AbortSignal.abort(), AbortSignal.timeout(1), AbortSignal.any([signal])]) {
                const following = new Request(url, { signal: valid }).signal;
                if (!(following instanceof AbortSignal) || following === valid ||
                    following.aborted !== valid.aborted || following.reason !== valid.reason) {
                    throw Error("valid signal not followed");
                }
            }
            "#,
            "request_signal_validation.mjs",
        )
        .unwrap();
}
