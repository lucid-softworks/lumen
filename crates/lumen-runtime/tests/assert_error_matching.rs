use lumen_runtime::Runtime;

#[test]
fn assert_error_matching() {
    Runtime::new()
        .eval_module(
            r#"
            import assert from "node:assert";

            function expectAssertionError(label, fn) {
              let caught;
              try {
                fn();
              } catch (e) {
                caught = e;
              }
              if (!caught || caught.code !== "ERR_ASSERTION") {
                throw new Error(`Expected ERR_ASSERTION for ${label}, got ${caught}`);
              }
            }

            async function expectAssertionErrorAsync(label, fn) {
              let caught;
              try {
                await fn();
              } catch (e) {
                caught = e;
              }
              if (!caught || caught.code !== "ERR_ASSERTION") {
                throw new Error(`Expected ERR_ASSERTION for ${label}, got ${caught}`);
              }
            }

            // Issue #1182 reproductions
            expectAssertionError("partialDeepStrictEqual message mismatch", () => {
              assert.partialDeepStrictEqual(new Error("a"), new Error("b"));
            });
            expectAssertionError("throws TypeError message mismatch", () => {
              assert.throws(() => { throw new TypeError("x"); }, new TypeError("z"));
            });

            // Positive controls
            assert.partialDeepStrictEqual(new Error("a"), new Error("a"));
            assert.throws(() => { throw new TypeError("x"); }, new TypeError("x"));

            // Name mismatches
            expectAssertionError("partialDeepStrictEqual TypeError vs Error", () => {
              assert.partialDeepStrictEqual(new TypeError("a"), new Error("a"));
            });
            expectAssertionError("partialDeepStrictEqual Error vs TypeError", () => {
              assert.partialDeepStrictEqual(new Error("a"), new TypeError("a"));
            });
            expectAssertionError("throws TypeError vs Error", () => {
              assert.throws(() => { throw new TypeError("x"); }, new Error("x"));
            });
            expectAssertionError("throws Error vs TypeError", () => {
              assert.throws(() => { throw new Error("x"); }, new TypeError("x"));
            });
            expectAssertionError("throws custom error name mismatch", () => {
              const err = new Error("x");
              err.name = "CustomError";
              assert.throws(() => { throw err; }, new Error("x"));
            });

            // Empty expected message matches Node.js semantics:
            // partialDeepStrictEqual ignores empty expected message, throws compares it strictly.
            assert.partialDeepStrictEqual(new Error("a"), new Error(""));
            assert.partialDeepStrictEqual(new Error("a"), new Error());
            expectAssertionError("partialDeepStrictEqual empty actual vs non-empty expected", () => {
              assert.partialDeepStrictEqual(new Error(""), new Error("a"));
            });
            expectAssertionError("throws non-empty actual vs empty expected", () => {
              assert.throws(() => { throw new Error("x"); }, new Error(""));
            });
            expectAssertionError("throws non-empty actual vs no-message expected", () => {
              assert.throws(() => { throw new Error("x"); }, new Error());
            });
            assert.throws(() => { throw new Error(""); }, new Error(""));

            // Nested errors and own enumerable properties
            expectAssertionError("partialDeepStrictEqual nested error message mismatch", () => {
              assert.partialDeepStrictEqual({ err: new Error("a") }, { err: new Error("b") });
            });
            assert.partialDeepStrictEqual({ err: new Error("a") }, { err: new Error("a") });

            const actualWithProps = new Error("a");
            actualWithProps.code = "E1";
            actualWithProps.extra = 2;
            const expectedWithProps = new Error("a");
            expectedWithProps.code = "E1";
            assert.partialDeepStrictEqual(actualWithProps, expectedWithProps);
            assert.throws(() => { throw actualWithProps; }, expectedWithProps);

            const wrongProp = new Error("a");
            wrongProp.code = "E2";
            expectAssertionError("partialDeepStrictEqual error own prop mismatch", () => {
              assert.partialDeepStrictEqual(actualWithProps, wrongProp);
            });
            expectAssertionError("throws error own prop mismatch", () => {
              assert.throws(() => { throw actualWithProps; }, wrongProp);
            });

            // Error cause in partialDeepStrictEqual
            expectAssertionError("partialDeepStrictEqual cause mismatch", () => {
              assert.partialDeepStrictEqual(new Error("a", { cause: 1 }), new Error("a", { cause: 2 }));
            });
            assert.partialDeepStrictEqual(new Error("a", { cause: 1 }), new Error("a"));
            expectAssertionError("partialDeepStrictEqual missing cause", () => {
              assert.partialDeepStrictEqual(new Error("a"), new Error("a", { cause: 1 }));
            });
            assert.partialDeepStrictEqual(
              new Error("a", { cause: { x: 1, y: 2 } }),
              new Error("a", { cause: { x: 1 } }),
            );

            // Non-error values vs Error instances
            expectAssertionError("partialDeepStrictEqual Error vs plain object", () => {
              assert.partialDeepStrictEqual(new Error("a"), { name: "Error", message: "a" });
            });
            expectAssertionError("partialDeepStrictEqual plain object vs Error", () => {
              assert.partialDeepStrictEqual({ name: "Error", message: "a" }, new Error("a"));
            });
            assert.throws(() => { throw new Error("x"); }, { name: "Error", message: "x" });
            assert.throws(() => { throw new Error("x"); }, { message: "x" });
            expectAssertionError("throws plain object message mismatch", () => {
              assert.throws(() => { throw new Error("x"); }, { message: "y" });
            });
            expectAssertionError("throws null vs Error", () => {
              assert.throws(() => { throw null; }, new Error("x"));
            });
            assert.throws(() => { throw { name: "Error", message: "x" }; }, new Error("x"));

            // doesNotThrow shares matchError
            const original = new TypeError("x");
            let rethrown;
            try {
              assert.doesNotThrow(() => { throw original; }, new TypeError("z"));
            } catch (e) {
              rethrown = e;
            }
            if (rethrown !== original) {
              throw new Error(`Expected doesNotThrow to rethrow original error, got ${rethrown}`);
            }
            expectAssertionError("doesNotThrow matching Error instance", () => {
              assert.doesNotThrow(() => { throw new TypeError("x"); }, new TypeError("x"));
            });

            // rejects shares matchError
            await expectAssertionErrorAsync("rejects TypeError message mismatch", () =>
              assert.rejects(Promise.reject(new TypeError("x")), new TypeError("z")),
            );
            await assert.rejects(Promise.reject(new TypeError("x")), new TypeError("x"));
            "#,
            "assert_error_matching.mjs",
        )
        .unwrap();
}
