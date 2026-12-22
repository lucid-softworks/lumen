use lumen_runtime::Runtime;

#[test]
fn fetch_dispatcher() {
    Runtime::new()
        .eval_module(
            r#"
            const url = "http://example.invalid/path?q=1";
            const cause = Error("stop");
            for (const dispatch of [() => { throw cause; }, (_, h) => h.onError(cause)]) {
                let caught;
                try { await fetch(url, {dispatcher: {dispatch}}); } catch (e) { caught = e; }
                if (!(caught instanceof TypeError) || caught.cause !== cause) throw Error("lost dispatch error");
            }
            const dispatcher = {
                dispatch(options, handler) {
                    if (options.origin !== "http://example.invalid" || options.path !== "/path?q=1" ||
                        options.method !== "POST" || options.body[0] !== 65) throw Error("request");
                    handler.onConnect(() => {});
                    handler.onHeaders(201, ["x-test", "yes"], () => {}, "Created");
                    handler.onData(new Uint8Array([65]));
                    handler.onData(new Uint8Array([66]));
                    handler.onComplete();
                }
            };
            const response = await fetch(url, {dispatcher, method: "POST", body: "A"});
            if (response.status !== 201 || response.headers.get("x-test") !== "yes" ||
                await response.text() !== "AB") throw Error("response");
            "#,
            "fetch_dispatcher.mjs",
        )
        .unwrap();
}
