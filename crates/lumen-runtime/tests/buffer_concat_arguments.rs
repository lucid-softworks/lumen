use lumen_runtime::Runtime;

// The same script passes in Node.js 26.15.1.
#[test]
fn buffer_concat_arguments() {
    Runtime::new()
        .eval_module(
            r#"
            import assert from "node:assert/strict";
            import vm from "node:vm";
            const ab = Buffer.from("ab");
            const invalidType = (fn, message) => assert.throws(fn, { name: "TypeError", code: "ERR_INVALID_ARG_TYPE", message });

            for (const [list, received] of [[undefined, "undefined"], ["a", "type string ('a')"], [new Set([ab]), "an instance of Set"]]) {
                invalidType(() => Buffer.concat(list), `The "list" argument must be an instance of Array. Received ${received}`);
            }
            // An item is checked even when the length leaves it out.
            invalidType(() => Buffer.concat([ab, 5], 1), 'The "list[1]" argument must be an instance of Buffer or Uint8Array. Received type number (5)');
            for (const item of ["cd", undefined, new Uint16Array(2), new DataView(new ArrayBuffer(1))]) {
                assert.throws(() => Buffer.concat([ab, item]), { code: "ERR_INVALID_ARG_TYPE" });
            }
            for (const length of ["1", null]) assert.throws(() => Buffer.concat([ab], length), { code: "ERR_INVALID_ARG_TYPE" });
            for (const length of [-1, 1.5, NaN]) assert.throws(() => Buffer.concat([ab], length), { name: "RangeError", code: "ERR_OUT_OF_RANGE" });

            // The length of an empty list is ignored.
            assert.equal(Buffer.concat([], -1).length, 0);
            assert.equal(Buffer.concat([], 5).length, 0);
            assert.equal(Buffer.concat([ab, new Uint8Array([99])]).toString(), "abc");
            assert.equal(Buffer.concat([ab, ab], 3).toString(), "aba");
            assert.equal(Buffer.concat([ab], 4).toString("hex"), "61620000");
            assert.equal(Buffer.concat([ab], 0).length, 0);
            // Items are read by index: once to check them and once to copy them.
            for (const length of [undefined, 1]) {
                let reads = 0;
                const list = [null];
                Object.defineProperty(list, 0, { get() { return Buffer.from([++reads]); } });
                assert.deepEqual([Buffer.concat(list, length)[0], reads], [2, 2]);
                const iterable = [ab];
                iterable[Symbol.iterator] = function* () { yield Buffer.from("z"); };
                assert.equal(Buffer.concat(iterable, length).toString(), length ? "a" : "ab");
            }
            // The value that is copied must be valid too.
            let reads = 0;
            const changing = [ab, null];
            Object.defineProperty(changing, 1, { get() { return ++reads > 1 ? 5 : ab; } });
            assert.throws(() => Buffer.concat(changing), TypeError);
            assert.equal(Buffer.concat([vm.runInNewContext("new Uint8Array([100])")]).toString(), "d");
            "#,
            "buffer_concat_arguments.mjs",
        )
        .unwrap();
}
