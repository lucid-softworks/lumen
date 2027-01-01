use lumen_runtime::{Completion, Runtime};

#[test]
fn dom_exception_has_legacy_codes_and_a_cause() {
    let source = r##"
        const assert = require("node:assert");

        for (const [name, code] of [["IndexSizeError", 1], ["NotFoundError", 8], ["AbortError", 20], ["DataCloneError", 25],
          ["EncodingError", 0], ["Other", 0]]) {
          const error = new DOMException("message", name);
          assert.deepStrictEqual([error.name, error.code, error.message], [name, code, "message"]);
          assert.deepStrictEqual(Object.keys(error), []);
        }
        assert.strictEqual(new DOMException().name, "Error");
        assert.strictEqual(DOMException.ABORT_ERR, 20);
        assert.strictEqual(DOMException.prototype.DATA_CLONE_ERR, 25);
        assert.strictEqual(Object.keys(DOMException).length, 25);
        assert.deepStrictEqual(Object.getOwnPropertyDescriptor(DOMException, "TIMEOUT_ERR"),
          { value: 23, writable: false, enumerable: true, configurable: false });

        const cause = {};
        const error = new DOMException("message", { name: "TimeoutError", cause });
        assert.deepStrictEqual([error.name, error.code], ["TimeoutError", 23]);
        assert.strictEqual(error.cause, cause);
        assert.strictEqual(Object.getOwnPropertyDescriptor(error, "cause").enumerable, false);
        assert.ok(!("cause" in new DOMException("message", { name: "TimeoutError" })));

        // Errors that the runtime creates have a code too.
        assert.strictEqual(AbortSignal.abort().reason.code, 20);
        assert.throws(() => atob("*"), { name: "InvalidCharacterError", code: 5 });

        const copy = structuredClone(error);
        assert.ok(copy instanceof DOMException && copy !== error);
        assert.deepStrictEqual([copy.name, copy.code, copy.message], ["TimeoutError", 23, "message"]);
    "##;
    if let Completion::Throw { name, message } = Runtime::new().eval(source).unwrap() {
        panic!("{name}: {message}");
    }
}
