const assert = require("node:assert/strict");
const http2 = require("node:http2");
const code = "ERR_STREAM_WRITE_AFTER_END";
const chunks = {
  "/null": null, "/undefined": undefined, "/number": 5, "/object": {},
  "/array-buffer": new ArrayBuffer(1), "/string": "late", "/no-listener": null,
};
const server = http2.createServer((req, res) => {
  const chunk = chunks[req.url];
  const callbacks = [];
  const rawErrors = [];
  let errors = 0;
  res.on("error", () => errors++);
  // Without a listener, the error must not reach the process either.
  if (req.url !== "/no-listener") res.stream.on("error", error => rawErrors.push(error.code));
  res.on("close", () => setImmediate(() => {
    assert.deepStrictEqual(callbacks, [code, code]);
    assert.deepStrictEqual(rawErrors, req.url === "/no-listener" ? [] : [code]);
    assert.strictEqual(errors, 0);
    console.log("write after end", req.url);
  }));
  res.end("ok");
  assert.strictEqual(res.write(chunk, error => callbacks.push(error.code)), false);
  assert.strictEqual(res.write(chunk, "utf8", error => callbacks.push(error.code)), false);
  assert.strictEqual(res.write(chunk), false);
  assert.deepStrictEqual(callbacks, []);
});
server.on("session", session => session.on("close", () => server.close()));
server.listen(0, "127.0.0.1", () => console.log("port", server.address().port));
server.address()?.port;
