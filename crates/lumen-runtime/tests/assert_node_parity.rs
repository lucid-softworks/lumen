use lumen_runtime::Runtime;

#[test]
fn validation_object_regexp_matches_string_property() {
    Runtime::new()
        .eval_module(
            r#"
            import assert from "node:assert";
            const failsWith = (fn) => {
                try { fn(); } catch (e) { if (e.code === "ERR_ASSERTION") return; throw e; }
                throw Error("expected an assertion failure");
            };
            const raise = (props) => () => { throw Object.assign(new TypeError("xyz"), props); };

            assert.throws(raise(), { message: /y/ });
            assert.throws(raise(), { name: /^Type/, message: "xyz" });
            failsWith(() => assert.throws(raise(), { message: /q/ }));
            // A RegExp only tests strings. Anything else is still compared deep-strictly.
            failsWith(() => assert.throws(raise({ n: 5 }), { n: /5/ }));
            assert.throws(raise({ re: /a/g }), { re: /a/g });
            failsWith(() => assert.throws(raise({ re: /a/g }), { re: /a/ }));

            await assert.rejects(Promise.reject(new Error("xyz")), { message: /y/ });
            "#,
            "assert_regexp_property.mjs",
        )
        .unwrap();
}

#[test]
fn does_not_throw_rejects_invalid_expected() {
    Runtime::new()
        .eval_module(
            r#"
            import assert from "node:assert";
            const thrown = new Error("a");
            const raise = () => { throw thrown; };
            const caught = (fn) => { try { fn(); } catch (e) { return e; } throw Error("expected a throw"); };
            const prefix = 'The "expected" argument must be of type function or an instance of RegExp. Received ';
            const invalid = (e, received) => {
                if (!(e instanceof TypeError) || e.code !== "ERR_INVALID_ARG_TYPE" || e.message !== prefix + received)
                    throw Error("unexpected error: " + e.code + " " + e.message);
            };

            invalid(caught(() => assert.doesNotThrow(raise, new Error())), "an instance of Error");
            invalid(caught(() => assert.doesNotThrow(raise, { message: "a" })), "an instance of Object");
            invalid(caught(() => assert.doesNotThrow(raise, 5)), "type number (5)");
            invalid(caught(() => assert.doesNotThrow(raise, 5n)), "type bigint (5n)");
            // A constructor property without a name, primitive or not, falls back to inspect.
            invalid(caught(() => assert.doesNotThrow(raise, { constructor: 1 })), "[Object]");
            invalid(caught(() => assert.doesNotThrow(raise, { constructor: { name: "" } })), "[Object]");
            const rejected = (expected) => assert.doesNotReject(Promise.reject(thrown), expected).then(() => null, (e) => e);
            invalid(await rejected(new Error()), "an instance of Error");
            invalid(await rejected({ constructor: 1 }), "[Object]");
            invalid(await rejected({ constructor: { name: "" } }), "[Object]");

            // `expected` is only checked once something throws.
            assert.doesNotThrow(() => {}, new Error());
            await assert.doesNotReject(Promise.resolve(), {});
            // A missing or falsy `expected`, a matching RegExp or a matching class reports the unwanted exception.
            for (const expected of [undefined, null, 0, /a/, Error]) {
                if (caught(() => assert.doesNotThrow(raise, expected)).code !== "ERR_ASSERTION")
                    throw Error("expected ERR_ASSERTION for " + String(expected));
            }
            // A RegExp or class that doesn't match rethrows the original error.
            if (caught(() => assert.doesNotThrow(raise, /b/)) !== thrown) throw Error("RegExp miss was not rethrown");
            if (caught(() => assert.doesNotThrow(raise, TypeError)) !== thrown) throw Error("class miss was not rethrown");
            "#,
            "assert_does_not_throw_expected.mjs",
        )
        .unwrap();
}
