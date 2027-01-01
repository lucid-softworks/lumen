use lumen_runtime::{Completion, Runtime};

#[test]
fn buffer_write_keeps_characters_whole_and_checks_arguments() {
    let source = r##"
        const assert = require("node:assert");
        const write = (...args) => {
          const buffer = Buffer.alloc(6, 1);
          return [buffer.write(...args), buffer.toString("hex")];
        };

        // A character that does not fit is left out.
        assert.deepStrictEqual(write("h\u00e9\u00e9", 2), [3, "010168c3a901"]);
        assert.deepStrictEqual(write("a\u{1f600}", 2), [1, "010161010101"]);
        assert.deepStrictEqual(write("ab", 1, 3, "utf16le"), [2, "016100010101"]);
        assert.deepStrictEqual(write("\u00e9\u00e9", 0, 3, "latin1"), [2, "e9e901010101"]);

        assert.deepStrictEqual(write("abc", "hex"), [1, "ab0101010101"]);
        assert.deepStrictEqual(write("abc", 4), [2, "010101016162"]);
        assert.deepStrictEqual(write("abc", 4, "latin1"), [2, "010101016162"]);
        assert.deepStrictEqual(write("abc", 1, 2), [2, "016162010101"]);
        assert.deepStrictEqual(write("abc", 6), [0, "010101010101"]);
        assert.deepStrictEqual(write("ab", undefined, "hex"), [2, "616201010101"]);

        const range = (name, received) => ({
          name: "RangeError", code: "ERR_OUT_OF_RANGE",
          message: `The value of "${name}" is out of range. It must be >= 0 && <= 6. Received ${received}`,
        });
        assert.throws(() => write("a", 7), range("offset", 7));
        assert.throws(() => write("a", -1), range("offset", -1));
        assert.throws(() => write("a", 1, 9), range("length", 9));
        assert.throws(() => write("a", 1, -1), range("length", -1));
        const type = { name: "TypeError", code: "ERR_INVALID_ARG_TYPE" };
        for (const args of [[1], [], [{}], ["a", null], ["a", {}], ["a", 1, null]]) {
          assert.throws(() => write(...args), type);
        }
        assert.throws(() => write("a", 0, "nope"), { code: "ERR_UNKNOWN_ENCODING" });
    "##;
    if let Completion::Throw { name, message } = Runtime::new().eval(source).unwrap() {
        panic!("{name}: {message}");
    }
}
