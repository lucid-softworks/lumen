const assert = require("node:assert/strict");
const http2 = require("node:http2");
const server = http2.createServer((req, res) => {
  const stream = res.stream;
  stream.respond({ ":status": 200 });
  let rejected = 0;
  let written = 0;
  let errors = 0;
  stream.on("error", () => errors++);
  stream.on("finish", () => {
    assert.strictEqual(rejected, 0);
    assert.strictEqual(written, 1);
    assert.strictEqual(errors, 0);
    console.log("raw finished");
  });
  stream.cork();
  for (const [chunk, code] of [[null, "ERR_STREAM_NULL_VALUES"], [undefined, "ERR_INVALID_ARG_TYPE"], [42, "ERR_INVALID_ARG_TYPE"]]) {
    assert.throws(() => stream.write(chunk, () => rejected++), { name: "TypeError", code });
    assert.strictEqual(stream.writableLength, 0);
    assert.strictEqual(stream.writableCorked, 1);
    assert.strictEqual(stream.writableEnded, false);
  }
  stream.write("ok", error => { assert.ifError(error); written++; });
  stream.uncork();
  stream.end(null);
});
server.on("session", session => session.on("close", () => server.close()));
server.listen(0, "127.0.0.1", () => console.log("port", server.address().port));
server.address()?.port;
