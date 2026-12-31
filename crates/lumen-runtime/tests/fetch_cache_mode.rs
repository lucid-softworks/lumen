use lumen_runtime::Runtime;

#[test]
fn fetch_cache_mode() {
    Runtime::new()
        .eval_module(
            r#"
            const url = "http://example.invalid/";
            let calls = 0;
            const dispatcher = {dispatch(options, handler) {
              calls++;
              handler.onHeaders(200, [], () => {}, "OK");
              handler.onComplete();
            }};
            const request = new Request(url, {cache:"only-if-cached", mode:"same-origin"});
            if (request.clone().cache !== "only-if-cached" || new Request(url).cache !== "default") throw Error("cache");
            for (const mode of ["cors", "no-cors"]) {
              try { await fetch(request, {mode, dispatcher}); throw Error("invalid mode"); }
              catch (err) { if (!(err instanceof TypeError)) throw err; }
            }
            await fetch(request, {dispatcher});
            if (calls !== 1) throw Error("dispatch count");
            "#,
            "fetch_cache_mode.mjs",
        )
        .unwrap();
}
