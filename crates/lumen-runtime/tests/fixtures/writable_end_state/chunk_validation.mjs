import assert from "node:assert/strict";
import { Writable, Duplex } from "node:stream";

const nullError = {
  name: "TypeError",
  code: "ERR_STREAM_NULL_VALUES",
  message: "May not write null values to stream",
};
const invalidChunks = [
  [undefined, "undefined"],
  [1, "type number (1)"],
  [false, "type boolean (false)"],
  [{}, "an instance of Object"],
  [[], "an instance of Array"],
  [Symbol(), "type symbol (Symbol())"],
  [1n, "type bigint (1n)"],
  [new ArrayBuffer(2), "an instance of ArrayBuffer"],
];
const create = (duplex, objectMode, write) => duplex
  ? new Duplex({ objectMode, read() {}, write })
  : new Writable({ objectMode, write });

for (const duplex of [false, true]) {
  for (const objectMode of [false, true]) {
    for (const phase of ["live", "ended", "destroyed"]) {
      const events = [];
      const accepted = [];
      const stream = create(duplex, objectMode, (chunk, encoding, callback) => {
        accepted.push(chunk);
        callback();
      });
      stream.on("error", error => events.push(error));
      if (phase === "ended") stream.end();
      if (phase === "destroyed") stream.destroy();
      if (phase === "live") stream.cork();
      const length = stream.writableLength;
      const corked = stream.writableCorked;
      let rejectedCallbacks = 0;
      const rejected = () => { rejectedCallbacks++; };
      assert.throws(() => stream.write(null), nullError);
      assert.throws(() => stream.write(null, rejected), nullError);
      assert.throws(() => stream.write(null, "nonsense", rejected), nullError);
      if (!objectMode) {
        for (const [chunk, received] of invalidChunks) {
          assert.throws(() => stream.write(chunk, rejected), {
            name: "TypeError", code: "ERR_INVALID_ARG_TYPE",
            message: 'The "chunk" argument must be of type string or an instance of Buffer, TypedArray, or DataView. Received ' + received,
          });
        }
      }
      assert.equal(stream.writableLength, length);
      assert.equal(stream.writableCorked, corked);
      if (phase === "live") {
        stream.uncork();
        const valid = objectMode
          ? [undefined, false, 42, {}, Symbol("object")]
          : ["é", new Uint8Array([1, 2]), new Uint16Array([0x0102]), new DataView(new Uint8Array([3, 4]).buffer)];
        for (const chunk of valid) stream.write(chunk);
        await new Promise((resolve, reject) => stream.end(null, error => error ? reject(error) : resolve()));
        assert.deepEqual(accepted, objectMode ? valid : valid.map(chunk =>
          typeof chunk === "string" ? Buffer.from(chunk) : Buffer.from(chunk.buffer, chunk.byteOffset, chunk.byteLength)
        ));
      } else {
        await new Promise(resolve => setImmediate(resolve));
        assert.deepEqual(accepted, []);
      }
      assert.deepEqual(events, []);
      assert.equal(rejectedCallbacks, 0);
    }
  }
}
globalThis.passed = true;
