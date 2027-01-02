//! Expected values come from Node.js 26.15.1.

use lumen_runtime::Runtime;

#[test]
fn url_state_stays_out_of_enumeration_and_copies() {
    Runtime::new()
        .eval_module(
            r#"
            import assert from "node:assert/strict";

            class Params extends URLSearchParams {}
            const url = new URL("https://example.org/?a=1");
            assert.deepEqual(Object.keys(url), []);
            const params = url.searchParams;
            params.set("a", "2");
            assert.equal(url.search, "?a=2");
            url.search = "?b=3";
            assert.equal(url.searchParams, params);
            assert.equal(params.get("b"), "3");

            for (const value of [url, params, new URLSearchParams("a=1"), new Params({a: "1"})]) {
                assert.deepEqual(Object.keys(value), []);
                assert.deepEqual({...value}, {});
                value.extra = 42;
                assert.deepEqual(Object.assign({}, value), {extra: 42});
            }
            "#,
            "url_enumeration.mjs",
        )
        .unwrap();
}

#[test]
fn deep_equality_compares_url_hrefs_but_not_search_params_state() {
    Runtime::new()
        .eval_module(
            r#"
            import assert from "node:assert";
            import {isDeepStrictEqual} from "node:util";

            const url = new URL("https://example.org/?a=1");
            const params = url.searchParams;
            const other = new URLSearchParams("a=2");
            assert.deepStrictEqual(params, other);
            assert.partialDeepStrictEqual(params, other);
            assert.strictEqual(isDeepStrictEqual(params, other), true);
            assert.strictEqual(isDeepStrictEqual(other, {}, true), false);
            params.extra = 42;
            assert.notDeepStrictEqual(params, other);
            assert.notDeepEqual(other, {});

            const copy = new URL(url.href);
            assert.deepStrictEqual(url, copy);
            assert.strictEqual(isDeepStrictEqual(url, copy), true);
            copy.searchParams.set("a", "2");
            assert.strictEqual(isDeepStrictEqual(url, copy), false);
            assert.notDeepStrictEqual(url, copy);
            assert.throws(() => assert.partialDeepStrictEqual(url, copy), {code: "ERR_ASSERTION"});
            "#,
            "url_equality.mjs",
        )
        .unwrap();
}
