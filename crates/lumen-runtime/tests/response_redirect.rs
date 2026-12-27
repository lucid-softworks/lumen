use lumen_runtime::Runtime;

#[test]
fn response_redirect_validates_status_and_preserves_location() {
    Runtime::new()
        .eval_module(
            r#"
            import assert from "node:assert";
            const url = "http://example.com/a b";
            const location = "http://example.com/a%20b";
            for (const status of [301, 302, 303, 307, 308]) {
              const response = Response.redirect(url, status);
              assert.strictEqual(response.status, status);
              assert.strictEqual(response.body, null);
              assert.strictEqual(response.redirected, false);
              for (const copy of [response, response.clone()]) {
                assert.strictEqual(copy.headers.get("location"), location);
                assert.throws(() => copy.headers.set("Location", "/other"), TypeError);
                assert.throws(() => copy.headers.delete("location"), TypeError);
                assert.throws(() => copy.headers.append("x", "1"), TypeError);
              }
              const headers = new Headers(response.headers);
              headers.set("location", "/other");
            }
            assert.strictEqual(Response.redirect(url).status, 302);
            assert.strictEqual(Response.redirect(new URL(url), "307").status, 307);
            assert.strictEqual(Response.redirect(url, 65536 + 301).status, 301);
            for (const status of [200, 300, 304, 305, 306, 309, NaN]) {
              assert.throws(() => Response.redirect(url, status), RangeError);
            }
            assert.throws(() => Response.redirect("/relative"), TypeError);
            assert.throws(() => Response.redirect(), TypeError);
            assert.throws(() => Response.redirect(Symbol()), TypeError);
            "#,
            "response_redirect.mjs",
        )
        .unwrap();
}
