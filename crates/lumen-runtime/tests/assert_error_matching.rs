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

            // doesNotThrow accepts error constructors, not instances.
            const original = new TypeError("x");
            let rethrown;
            try {
              assert.doesNotThrow(() => { throw original; }, RangeError);
            } catch (e) {
              rethrown = e;
            }
            if (rethrown !== original) {
              throw new Error(`Expected doesNotThrow to rethrow original error, got ${rethrown}`);
            }
            expectAssertionError("doesNotThrow matching error constructor", () => {
              assert.doesNotThrow(() => { throw new TypeError("x"); }, TypeError);
            });

            // rejects shares matchError
            await expectAssertionErrorAsync("rejects TypeError message mismatch", () =>
              assert.rejects(Promise.reject(new TypeError("x")), new TypeError("z")),
            );
            await assert.rejects(Promise.reject(new TypeError("x")), new TypeError("x"));
            await expectAssertionErrorAsync("rejects non-empty actual vs empty expected", () =>
              assert.rejects(Promise.reject(new Error("x")), new Error("")),
            );
            await expectAssertionErrorAsync("rejects non-empty actual vs no-message expected", () =>
              assert.rejects(Promise.reject(new Error("x")), new Error()),
            );
            await assert.rejects(Promise.reject(new Error("")), new Error(""));

            // Non-enumerable Error name/message and validation object fields share matchErrorField
            const msgDiskRe = Object.defineProperty(new Error(), "message", { value: /disk/ });
            const msgEmptyRe = Object.defineProperty(new Error(), "message", { value: /^$/ });
            const nameTypeRe = Object.defineProperty(new Error(), "name", { value: /Type/ });
            const typeDiskRe = Object.defineProperties(new Error(), {
              name: { value: /Type/ },
              message: { value: /disk/ },
            });
            const msgNum42 = Object.defineProperty(new Error(), "message", { value: 42 });
            const msgNumRe = Object.defineProperty(new Error(), "message", { value: /42/ });
            const msgReGlobal = Object.defineProperty(new Error(), "message", { value: /a/g });
            const msgRePlain = Object.defineProperty(new Error(), "message", { value: /a/ });

            // throws: message/name patterns
            assert.throws(() => { throw new Error("disk full"); }, msgDiskRe);
            expectAssertionError("throws Error message RegExp mismatch", () => {
              assert.throws(() => { throw new Error("other"); }, msgDiskRe);
            });
            expectAssertionError("throws Error message RegExp with name mismatch", () => {
              assert.throws(() => { throw new TypeError("disk full"); }, msgDiskRe);
            });
            assert.throws(() => { throw new Error(""); }, msgEmptyRe);
            expectAssertionError("throws Error empty message RegExp mismatch", () => {
              assert.throws(() => { throw new Error("a"); }, msgEmptyRe);
            });
            assert.throws(() => { throw new TypeError(""); }, nameTypeRe);
            expectAssertionError("throws Error name RegExp with message mismatch", () => {
              assert.throws(() => { throw new TypeError("x"); }, nameTypeRe);
            });
            expectAssertionError("throws Error name RegExp mismatch", () => {
              assert.throws(() => { throw new RangeError(""); }, nameTypeRe);
            });
            assert.throws(() => { throw new TypeError("disk full"); }, typeDiskRe);
            expectAssertionError("throws Error name+message RegExp name mismatch", () => {
              assert.throws(() => { throw new Error("disk full"); }, typeDiskRe);
            });
            expectAssertionError("throws Error name+message RegExp message mismatch", () => {
              assert.throws(() => { throw new TypeError("other"); }, typeDiskRe);
            });
            assert.throws(() => { throw new Error("disk full"); }, { message: /disk/ });
            expectAssertionError("throws plain object message RegExp mismatch", () => {
              assert.throws(() => { throw new Error("other"); }, { message: /disk/ });
            });
            assert.throws(() => { throw new TypeError("x"); }, { name: /^Type/, message: /x/ });
            expectAssertionError("throws plain object name RegExp mismatch", () => {
              assert.throws(() => { throw new RangeError("x"); }, { name: /^Type/, message: /x/ });
            });
            // A RegExp only tests strings; non-strings are compared deep-strictly.
            expectAssertionError("throws non-string message vs RegExp", () => {
              assert.throws(() => { throw msgNum42; }, msgNumRe);
            });
            assert.throws(() => { throw msgReGlobal; }, Object.defineProperty(new Error(), "message", { value: /a/g }));
            expectAssertionError("throws RegExp message flag mismatch", () => {
              assert.throws(() => { throw msgRePlain; }, msgReGlobal);
            });

            // rejects: message/name patterns
            await assert.rejects(Promise.reject(new Error("disk full")), msgDiskRe);
            await expectAssertionErrorAsync("rejects Error message RegExp mismatch", () =>
              assert.rejects(Promise.reject(new Error("other")), msgDiskRe),
            );
            await expectAssertionErrorAsync("rejects Error message RegExp with name mismatch", () =>
              assert.rejects(Promise.reject(new TypeError("disk full")), msgDiskRe),
            );
            await assert.rejects(Promise.reject(new Error("")), msgEmptyRe);
            await expectAssertionErrorAsync("rejects Error empty message RegExp mismatch", () =>
              assert.rejects(Promise.reject(new Error("a")), msgEmptyRe),
            );
            await assert.rejects(Promise.reject(new TypeError("")), nameTypeRe);
            await expectAssertionErrorAsync("rejects Error name RegExp with message mismatch", () =>
              assert.rejects(Promise.reject(new TypeError("x")), nameTypeRe),
            );
            await expectAssertionErrorAsync("rejects Error name RegExp mismatch", () =>
              assert.rejects(Promise.reject(new RangeError("")), nameTypeRe),
            );
            await assert.rejects(Promise.reject(new TypeError("disk full")), typeDiskRe);
            await expectAssertionErrorAsync("rejects Error name+message RegExp name mismatch", () =>
              assert.rejects(Promise.reject(new Error("disk full")), typeDiskRe),
            );
            await expectAssertionErrorAsync("rejects Error name+message RegExp message mismatch", () =>
              assert.rejects(Promise.reject(new TypeError("other")), typeDiskRe),
            );
            await assert.rejects(Promise.reject(new Error("disk full")), { message: /disk/ });
            await expectAssertionErrorAsync("rejects plain object message RegExp mismatch", () =>
              assert.rejects(Promise.reject(new Error("other")), { message: /disk/ }),
            );
            await assert.rejects(Promise.reject(new TypeError("x")), { name: /^Type/, message: /x/ });
            await expectAssertionErrorAsync("rejects plain object name RegExp mismatch", () =>
              assert.rejects(Promise.reject(new RangeError("x")), { name: /^Type/, message: /x/ }),
            );
            await expectAssertionErrorAsync("rejects non-string message vs RegExp", () =>
              assert.rejects(Promise.reject(msgNum42), msgNumRe),
            );
            await assert.rejects(
              Promise.reject(msgReGlobal),
              Object.defineProperty(new Error(), "message", { value: /a/g }),
            );
            await expectAssertionErrorAsync("rejects RegExp message flag mismatch", () =>
              assert.rejects(Promise.reject(msgRePlain), msgReGlobal),
            );
            "#,
            "assert_error_matching.mjs",
        )
        .unwrap();
}
