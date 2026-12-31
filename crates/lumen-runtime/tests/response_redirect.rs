use lumen_runtime::Runtime;

#[test]
fn response_redirect_sets_the_location_and_checks_the_status() {
    let source = r#"
        const check = (actual, expected) => {
            if (actual !== expected) throw Error(`got ${actual}, expected ${expected}`);
        };
        const redirect = (...args) => {
            try {
                const response = Response.redirect(...args);
                return [response.status, response.headers.get("location"), response.body, response.ok].join();
            } catch (error) { return error.name; }
        };
        check(redirect("http://a/x y"), "302,http://a/x%20y,,false");
        for (const status of [301, 302, 303, 307, 308, "307"]) {
            check(redirect("http://a", status), `${Number(status)},http://a/,,false`);
        }
        check(redirect(new URL("http://b/?q#h"), undefined), "302,http://b/?q#h,,false");
        for (const status of [200, 300, 304, 306, 400, null, NaN]) {
            check(redirect("http://a", status), "RangeError");
        }
        // The address is converted to a string before the status is converted.
        const urlError = new RangeError("URL conversion");
        const statusError = new EvalError("status conversion");
        let statusConverted = false;
        try {
            Response.redirect(
                { toString() { throw urlError; } },
                { valueOf() { statusConverted = true; throw statusError; } },
            );
            throw Error("URL conversion should throw");
        } catch (error) {
            check(error, urlError);
            check(statusConverted, false);
        }
        // Status conversion happens before parsing the address, but range validation happens after.
        try {
            Response.redirect("::", { valueOf() { throw statusError; } });
            throw Error("status conversion should throw");
        } catch (error) {
            check(error, statusError);
        }
        check(redirect("/relative", 200), "TypeError");
        check(redirect(), "TypeError");
        check(Response.redirect.length, 1);

        const failure = (action) => {
            try { action(); } catch (error) { return `${error.name}: ${error.message}`; }
        };
        const original = Response.redirect("https://a");
        for (const response of [original, original.clone()]) {
            const { headers } = response;
            check(failure(() => headers.set("location", "https://b")), "TypeError: immutable");
            check(failure(() => headers.append("location", "https://b")), "TypeError: immutable");
            check(failure(() => headers.delete("location")), "TypeError: immutable");
            check(headers.get("location"), "https://a/");
        }
        check(failure(() => Response.error().headers.set("a", "b")), "TypeError: immutable");
        // Copies can be changed.
        for (const { headers } of [{ headers: new Headers(original.headers) }, new Response(null, original)]) {
            headers.set("location", "https://b");
            check(headers.get("location"), "https://b");
        }
    "#;
    Runtime::new()
        .eval_module(source, "response_redirect.mjs")
        .unwrap();
}
