//! `randomBytes`, `randomFill`, `randomFillSync` and `randomInt` check their arguments as Node does.

use lumen_runtime::{Completion, Runtime};

#[test]
fn random_functions_validate_their_arguments() {
    let source = r#"
        const assert = require('node:assert');
        const crypto = require('node:crypto');
        const type = { name: 'TypeError', code: 'ERR_INVALID_ARG_TYPE' };
        const range = { name: 'RangeError', code: 'ERR_OUT_OF_RANGE' };
        const none = () => { throw Error('called after invalid arguments'); };

        for (const size of [undefined, null, '16', 16n, {}]) {
            assert.throws(() => crypto.randomBytes(size), type);
            assert.throws(() => crypto.randomBytes(size, none), type);
        }
        for (const size of [-1, NaN, Infinity, 2 ** 31]) assert.throws(() => crypto.randomBytes(size), range);
        assert.throws(() => crypto.randomBytes(1, null), type);
        assert.strictEqual(crypto.randomBytes(0).length, 0);
        assert.strictEqual(crypto.randomBytes(1.9).length, 1);

        for (const buf of [undefined, 'text', [1], {}]) {
            assert.throws(() => crypto.randomFillSync(buf), type);
            assert.throws(() => crypto.randomFill(buf, none), type);
        }
        const four = Buffer.alloc(4);
        for (const [args, error] of [
            [['1'], type], [[null], type], [[0, '1'], type], [[0, null], type],
            [[-1], range], [[5], range], [[NaN], range], [[0, -1], range], [[0, 5], range], [[2, 3], range],
        ]) {
            assert.throws(() => crypto.randomFillSync(four, ...args), error);
            // Invalid arguments throw to the caller and never reach the callback.
            assert.throws(() => crypto.randomFill(four, ...args, none), error);
        }
        assert.throws(() => crypto.randomFill(four), type);
        assert.deepStrictEqual([...four], [0, 0, 0, 0]);
        assert.strictEqual(crypto.randomFillSync(four, 4), four);

        // Offsets and sizes count elements. 64 random bits are all zero once in 2 ** 64 runs.
        const words = new Uint32Array(8);
        assert.strictEqual(crypto.randomFillSync(words, 2, 2), words);
        assert.ok(words.subarray(2, 4).some((word) => word !== 0));
        assert.ok([...words.subarray(0, 2), ...words.subarray(4)].every((word) => word === 0));
        assert.throws(() => crypto.randomFillSync(words, 7, 2), range);
        const inner = new ArrayBuffer(24);
        crypto.randomFillSync(new DataView(inner, 8, 8));
        assert.ok(new Uint8Array(inner, 8, 8).some((byte) => byte !== 0));
        assert.ok([...new Uint8Array(inner, 0, 8), ...new Uint8Array(inner, 16)].every((byte) => byte === 0));

        for (const args of [[], ['5'], [1.5], [null, 5], [0, NaN], [0, 2 ** 53], [0, 5, 1]]) {
            assert.throws(() => crypto.randomInt(...args), type);
        }
        for (const args of [[0], [5, 5], [5, 4], [2 ** 48], [-1, 2 ** 48 - 1]]) {
            assert.throws(() => crypto.randomInt(...args), range);
            assert.throws(() => crypto.randomInt(...args, none), range);
        }
        assert.strictEqual(crypto.randomInt(1), 0);
        assert.strictEqual(crypto.randomInt(-3, -2), -3);
        assert.strictEqual(crypto.randomInt(7, 8, undefined), 7);
        assert.ok(crypto.randomInt(2 ** 48 - 1) < 2 ** 48 - 1);

        globalThis.done = 0;
        crypto.randomBytes(3, (error, bytes) => { if (error === null && bytes.length === 3) done++; });
        crypto.randomFill(four, (error, buf) => { if (error === null && buf === four) done++; });
        crypto.randomFill(four, 1, 2, (error, buf) => { if (error === null && buf === four) done++; });
        crypto.randomInt(1, (error, n) => { if (!error && n === 0) done++; });
        crypto.randomInt(4, 5, (error, n) => { if (!error && n === 4) done++; });
    "#;
    let mut runtime = Runtime::new();
    for source in [source, "if (done !== 5) throw Error(`${done} callbacks`);"] {
        if let Completion::Throw { name, message } = runtime.eval(source).unwrap() {
            panic!("{name}: {message}");
        }
    }
}
