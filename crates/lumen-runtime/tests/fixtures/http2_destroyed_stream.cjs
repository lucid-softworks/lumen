const assert = require("node:assert/strict");
const http2 = require("node:http2");
const {NGHTTP2_NO_ERROR, NGHTTP2_INTERNAL_ERROR} = http2.constants;

const server = http2.createServer((req, res) => {
  if (req.url === "/live") {
    res.writeHead(201, {"x-live": "yes"});
    res.end("alive");
    return;
  }
  const stream = res.stream;
  // Once a write callback runs, destroying from within it must not settle that
  // same callback again. The already-sent bytes remain on the wire.
  if (req.url === "/raw-callback" || req.url === "/compat-callback") {
    const output = req.url === "/raw-callback" ? stream : res;
    let callbackCount = 0, closeCount = 0, finishCount = 0, afterDestroy = false;
    output.on("drain", () => assert.strictEqual(afterDestroy, false));
    output.on("finish", () => { finishCount++; });
    stream.on("close", () => {
      closeCount++;
      setTimeout(() => {
        assert.strictEqual(callbackCount, 1);
        assert.strictEqual(closeCount, 1);
        assert.strictEqual(finishCount, req.url === "/raw-callback" ? 0 : 1);
        console.log("destroyed", req.url);
      }, 20);
    });
    output.write("before", error => {
      assert.ifError(error);
      callbackCount++;
      stream.destroy();
      afterDestroy = true;
      res.end("after");
    });
    return;
  }
  if (req.url === "/pending-end") {
    let callbackCount = 0, finishCount = 0, closeCount = 0;
    stream.on("finish", () => { finishCount++; });
    stream.on("close", () => {
      closeCount++;
      setTimeout(() => {
        assert.strictEqual(callbackCount, 1);
        assert.strictEqual(finishCount, 0);
        assert.strictEqual(closeCount, 1);
        console.log("destroyed", req.url);
      }, 20);
    });
    // Destroy while a raw end with a chunk is pending; the callback must
    // settle once, and destruction cannot replay finish or close.
    stream.end("pending", () => { callbackCount++; });
    stream.destroy();
    stream.destroy();
    return;
  }
  const reason = req.url === "/error" ? new Error("destroy reason") : undefined;
  const code = reason ? NGHTTP2_INTERNAL_ERROR : NGHTTP2_NO_ERROR;
  const rejected = reason ? "ERR_STREAM_DESTROYED" : "ERR_STREAM_WRITE_AFTER_END";
  const events = [];
  const callbacks = [];
  let queued = 0;
  stream.on("aborted", () => {
    events.push("aborted");
    assert.strictEqual(stream.closed, true);
    assert.strictEqual(stream.destroyed, true);
    assert.strictEqual(stream.rstCode, code);
  });
  stream.on("error", error => {
    assert.strictEqual(error, reason);
    events.push("error");
  });
  stream.on("close", () => {
    events.push("close");
    // Callbacks dispatched after the close event must also have run by this point.
    setTimeout(() => {
      assert.strictEqual(events.join(","), reason ? "aborted,error,close" : "aborted,close");
      assert.strictEqual(callbacks.sort().join(","), req.url === "/error" ? "raw,write" : "end,raw,write");
      assert.strictEqual(queued, req.url === "/queued" ? 1 : 0);
      console.log("destroyed", req.url);
    }, 20);
  });
  res.on("error", error => { throw error; });
  let finished = 0, closed = 0;
  res.on("finish", () => { finished++; });
  res.on("close", () => {
    closed++;
    assert.strictEqual(finished, 1);
    assert.strictEqual(closed, 1);
  });

  // With a corked raw write, the stream has not yet emitted headers or DATA.
  if (req.url === "/queued") {
    stream.cork();
    stream.write("queued", error => {
      assert.strictEqual(error.code, "ERR_STREAM_DESTROYED");
      queued++;
    });
  }
  assert.strictEqual(stream.destroy(reason), stream);
  assert.strictEqual(stream.destroyed, true);
  assert.strictEqual(stream.closed, true);
  assert.strictEqual(stream.writable, false);
  assert.strictEqual(stream.readable, false);
  assert.strictEqual(stream.rstCode, code);
  assert.strictEqual(stream.destroy(), stream); // No second reset or close.
  stream.uncork();

  assert.strictEqual(res.writeHead(404, {"x-extra": "no"}), res);
  res.flushHeaders();
  assert.strictEqual(res.headersSent, false);
  assert.strictEqual(res.statusCode, 200);
  assert.strictEqual(res.write("after", error => {
    assert.strictEqual(error.code, rejected);
    callbacks.push("write");
  }), false);
  assert.strictEqual(res.end("after", () => callbacks.push("end")), res);
  assert.strictEqual(res.writableEnded, true);
  assert.strictEqual(stream.write("raw", error => {
    assert.strictEqual(error.code, rejected);
    callbacks.push("raw");
  }), false);
  assert.throws(() => stream.respond({":status": 500}), {code: "ERR_HTTP2_INVALID_STREAM"});
  assert.throws(() => stream.additionalHeaders({":status": 103}), {code: "ERR_HTTP2_INVALID_STREAM"});
  assert.strictEqual(res.headersSent, false);
});
server.on("session", session => session.on("close", () => server.close()));
server.listen(0, "127.0.0.1", () => console.log("port", server.address().port));
server.address()?.port;
