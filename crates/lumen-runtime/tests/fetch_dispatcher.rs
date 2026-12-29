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

#[test]
fn dispatcher_redirect_modes_do_not_start_a_native_request() {
    Runtime::new()
        .eval_module(
            r#"
            import assert from "node:assert/strict";
            const url = "http://example.invalid/path";
            let calls = 0;
            let aborts = 0;
            const dispatcher = {
                dispatch(options, handler) {
                    calls++;
                    assert.equal(options.path, "/path");
                    assert.deepStrictEqual(options.headers.slice(0, 4), ["X-Zebra", "1", "X-Apple", "2"]);
                    handler.onConnect(() => { aborts++; });
                    const proceed = handler.onHeaders(302, ["Location", "/next"], () => {}, "Found");
                    if (proceed) {
                        handler.onData(new Uint8Array([65]));
                        handler.onComplete();
                    }
                },
            };
            const request = new Request(url, {
                headers: [["X-Zebra", "1"], ["X-Apple", "2"]],
                redirect: "manual",
            });
            const manual = await fetch(request, { dispatcher });
            assert.equal(manual.status, 302);
            assert.equal(manual.url, url);
            assert.equal(manual.redirected, false);
            assert.equal(manual.headers.get("location"), "/next");
            assert.equal(await manual.text(), "A");
            assert.equal(calls, 1);
            assert.equal(aborts, 0);

            let error;
            try { await fetch(request, { dispatcher, redirect: "error" }); }
            catch (cause) { error = cause; }
            assert.ok(error instanceof TypeError);
            assert.equal(error.cause.message, "unexpected redirect");
            assert.equal(calls, 2);
            assert.equal(aborts, 1);
            "#,
            "fetch-dispatcher-redirects.mjs",
        )
        .unwrap();
}
