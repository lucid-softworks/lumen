const assert = require("node:assert/strict");
const http2 = require("node:http2");
const server = http2.createServer((req, res) => {
  const path = req.url;
  res.setHeader("x-early", "before");
  res.statusCode = 201;
  let rejectedCallbacks = 0;
  let validCallbacks = 0;
  let endCallbacks = 0;
  let errors = 0;
  res.on("error", () => errors++);
  res.on("finish", () => {
    assert.strictEqual(rejectedCallbacks, 0);
    assert.strictEqual(validCallbacks, path === "/end-null" ? 0 : 1);
    assert.strictEqual(endCallbacks, 1);
    assert.strictEqual(errors, 0);
    assert.strictEqual(res.writableEnded, true);
    assert.strictEqual(res.writableFinished, true);
    assert.strictEqual(res.writableLength, 0);
    console.log("finished", path);
  });
  if (path === "/end-null") {
    assert.strictEqual(res.headersSent, false);
    assert.strictEqual(res.end(null, error => {
      assert.ifError(error);
      endCallbacks++;
    }), res);
    return;
  }
  if (path === "/cork") res.cork();
  if (path === "/write") res.write("pre");
  if (path === "/head") res.writeHead(201);
  const length = res.writableLength;
  const corked = res.writableCorked;
  for (const invalidWrite of [
    () => res.write(null),
    () => res.write(null, () => rejectedCallbacks++),
    () => res.write(null, "utf8", () => rejectedCallbacks++),
    () => res.write(null, "invalid-encoding", () => rejectedCallbacks++),
  ]) {
    assert.throws(invalidWrite, {
      name: "TypeError", code: "ERR_STREAM_NULL_VALUES",
      message: "May not write null values to stream",
    });
    assert.strictEqual(res.headersSent, true);
    assert.strictEqual(res.writableLength, length);
    assert.strictEqual(res.writableCorked, corked);
    assert.strictEqual(res.writableEnded, false);
    assert.strictEqual(res.writableFinished, false);
    assert.strictEqual(rejectedCallbacks, 0);
    assert.strictEqual(errors, 0);
  }
  assert.throws(() => res.setHeader("x-late", "no"), { code: "ERR_HTTP2_HEADERS_SENT" });
  assert.strictEqual(res.getHeader("x-early"), "before");
  assert.strictEqual(res.getHeader("x-late"), undefined);
  res.write("ok", error => { assert.ifError(error); validCallbacks++; });
  if (path === "/cork") res.uncork();
  assert.strictEqual(res.end(null, error => { assert.ifError(error); endCallbacks++; }), res);
});
server.on("session", session => session.on("close", () => server.close()));
server.listen(0, "127.0.0.1", () => console.log("port", server.address().port));
server.address()?.port;
