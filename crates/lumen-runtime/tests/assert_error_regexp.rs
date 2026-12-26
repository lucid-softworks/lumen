use lumen_runtime::Runtime;

#[test]
fn bare_regexp_matches_the_stringified_error() {
    Runtime::new()
        .eval_module(
            r#"
            import assert from "node:assert";

            function caught(fn) {
                try { fn(); } catch (error) { return error; }
                throw Error("Expected an exception");
            }
            async function rejected(fn) {
                try { await fn(); } catch (error) { return error; }
                throw Error("Expected a rejection");
            }

            for (const [error, pattern, miss] of [
                [new TypeError("x"), /^TypeError: x$/, /^x$/],
                [Object.assign(new Error("x"), {name: "CustomError"}), /^CustomError: x$/, /^x$/],
                [new Error(""), /^Error$/, /^$/],
                [{message: "x"}, /^\[object Object\]$/, /^x$/],
                [{message: "x", toString() { return "custom"; }}, /^custom$/, /^x$/],
                ["plain", /^plain$/, /^unrelated$/],
                [42, /^42$/, /^unrelated$/],
                [null, /^null$/, /^unrelated$/],
                [undefined, /^undefined$/, /^unrelated$/],
                [Symbol("x"), /^Symbol\(x\)$/, /^x$/],
            ]) {
                const raise = () => { throw error; };
                const reject = () => Promise.reject(error);

                assert.throws(raise, pattern);
                assert.strictEqual(caught(() => assert.throws(raise, miss)).code, "ERR_ASSERTION");
                assert.strictEqual(caught(() => assert.doesNotThrow(raise, pattern)).code, "ERR_ASSERTION");
                assert.strictEqual(caught(() => assert.doesNotThrow(raise, miss)), error);

                await assert.rejects(reject, pattern);
                assert.strictEqual((await rejected(() => assert.rejects(reject, miss))).code, "ERR_ASSERTION");
                assert.strictEqual((await rejected(() => assert.doesNotReject(reject, pattern))).code, "ERR_ASSERTION");
                assert.strictEqual(await rejected(() => assert.doesNotReject(reject, miss)), error);
            }

            // Constructors, predicates and property matching retain their existing semantics.
            const error = new TypeError("x");
            const raise = () => { throw error; };
            assert.throws(raise, TypeError);
            assert.throws(raise, e => e === error);
            assert.throws(raise, {message: "x"});
            await assert.rejects(Promise.reject(error), {message: "x"});

            // String(error) executes the actual conversion exactly once per match.
            let calls = 0;
            error.toString = () => { calls++; return "custom"; };
            assert.throws(raise, /^custom$/);
            await assert.rejects(Promise.reject(error), /^custom$/);
            assert.strictEqual(caught(() => assert.doesNotThrow(raise, /^custom$/)).code, "ERR_ASSERTION");
            assert.strictEqual((await rejected(() => assert.doesNotReject(Promise.reject(error), /^custom$/))).code,
                "ERR_ASSERTION");
            assert.strictEqual(calls, 4);

            const conversionError = new Error("string conversion failed");
            error.toString = () => { throw conversionError; };
            assert.strictEqual(caught(() => assert.throws(raise, /x/)), conversionError);
            assert.strictEqual(await rejected(() => assert.rejects(Promise.reject(error), /x/)), conversionError);
            assert.strictEqual(caught(() => assert.doesNotThrow(raise, /x/)), conversionError);
            assert.strictEqual(await rejected(() => assert.doesNotReject(Promise.reject(error), /x/)), conversionError);
            "#,
            "assert_error_regexp.mjs",
        )
        .unwrap();
}

#[test]
fn bare_regexp_preserves_last_index() {
    Runtime::new()
        .eval_module(
            r#"
            import assert from "node:assert";

            const error = new TypeError("x");
            const raise = () => { throw error; };
            for (const pattern of [/TypeError/g, /TypeError/y]) {
                assert.throws(raise, pattern);
                assert.strictEqual(pattern.lastIndex, 9);
                let failure;
                try { assert.throws(raise, pattern); } catch (e) { failure = e; }
                assert.strictEqual(failure?.code, "ERR_ASSERTION");
                assert.strictEqual(pattern.lastIndex, 0);

                await assert.rejects(Promise.reject(error), pattern);
                assert.strictEqual(pattern.lastIndex, 9);
                let rethrown;
                try { await assert.doesNotReject(Promise.reject(error), pattern); } catch (e) { rethrown = e; }
                assert.strictEqual(rethrown, error);
                assert.strictEqual(pattern.lastIndex, 0);

                let unwanted;
                try { assert.doesNotThrow(raise, pattern); } catch (e) { unwanted = e; }
                assert.strictEqual(unwanted?.code, "ERR_ASSERTION");
                assert.strictEqual(pattern.lastIndex, 9);
            }
            "#,
            "assert_error_regexp_last_index.mjs",
        )
        .unwrap();
}
