// Run with node or lumen-cli, passing the path of a five-byte file containing "hello".
const fs = require("node:fs");
const { strict: assert } = require("node:assert");
const path = process.argv[2];
const readCallback = (p, o) => new Promise((resolve, reject) =>
  fs.readFile(p, o, (err, value) => err ? reject(err) : resolve(value)));
(async () => {
  assert.throws(() => fs.readFile(path, { buffer: null }, () => {}), { code: "ERR_INVALID_ARG_TYPE" });
  const handle = await fs.promises.open(path, "r");
  try {
    for (const read of [fs.readFileSync, readCallback, fs.promises.readFile]) {
      const storage = new Uint8Array(12).fill(0x21);
      const result = await read(path, { buffer: new DataView(storage.buffer, 2, 8) });
      assert.strictEqual(result.buffer, storage.buffer);
      assert.strictEqual(result.byteOffset, 2);
      assert.strictEqual(result.toString(), "hello");
      assert.strictEqual(Buffer.from(storage).toString(), "!!hello!!!!!");
      const shared = new Uint8Array(new SharedArrayBuffer(5));
      const sharedResult = await read(path, { buffer: shared });
      assert.strictEqual(sharedResult.buffer, shared.buffer);
      assert.strictEqual(shared[0], 104);
      let size = -1;
      assert.strictEqual(await read(path, { encoding: "hex", buffer(n) {
        size = n; return new Uint16Array(3);
      } }), "68656c6c6f");
      assert.strictEqual(size, 5);
      for (const [buffer, code] of [[Buffer.alloc(3), "ERR_INVALID_ARG_VALUE"],
                                    [() => null, "ERR_INVALID_ARG_TYPE"]]) {
        let actual;
        try { await read(path, { buffer }); } catch (e) { actual = e.code; }
        assert.strictEqual(actual, code);
      }
    }
    let code;
    try { await handle.readFile({ buffer: Buffer.alloc(3) }); } catch (e) { code = e.code; }
    assert.strictEqual(code, "ERR_INVALID_ARG_VALUE");
    const first = Buffer.alloc(2);
    await handle.read(first, 0, 2, null);
    const tail = Buffer.alloc(8, 0x21);
    const remaining = await handle.readFile({ buffer: tail });
    assert.strictEqual(remaining.buffer, tail.buffer);
    assert.strictEqual(remaining.toString(), "llo");
    assert.strictEqual(tail.toString(), "llo!!!!!");
    const eof = await handle.readFile({ buffer: tail });
    assert.strictEqual(eof.buffer, tail.buffer);
    assert.strictEqual(eof.length, 0);
    console.log("readFile buffer passed");
  } finally { await handle.close(); }
})().catch(e => { console.error(e); process.exit(1); });
