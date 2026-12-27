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
        // The address is read before the status.
        check(redirect("/relative", 200), "TypeError");
        check(redirect(), "TypeError");
        check(Response.redirect.length, 1);
    "#;
    Runtime::new()
        .eval_module(source, "response_redirect.mjs")
        .unwrap();
}
