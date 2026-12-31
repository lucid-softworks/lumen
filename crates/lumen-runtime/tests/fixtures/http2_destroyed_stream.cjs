const assert = require("node:assert/strict");
const http2 = require("node:http2");
const {NGHTTP2_NO_ERROR, NGHTTP2_INTERNAL_ERROR, NGHTTP2_CANCEL} = http2.constants;
const {addAbortSignal} = require("node:stream");
const trailerRequests = new WeakMap();

const server = http2.createServer((req, res) => {
  // A lower-numbered reset stream must not resurrect as a second request.
  assert.strictEqual(typeof req.url, "string");
  if (req.url === "/trailer") {
    const session = res.stream.session;
    const count = (trailerRequests.get(session) || 0) + 1;
    trailerRequests.set(session, count);
    assert.strictEqual(count, 1);
    res.stream.destroy();
    if (req.headers["x-raw-wire"] !== "yes") console.log("destroyed", req.url);
    return;
  }
  if (req.url === "/after-trailer") {
    assert.strictEqual(trailerRequests.get(res.stream.session), 1);
    // The same trailer field/value is sent on the next request, allowing
    // Node's HPACK encoder to reference the table entry from the late trailer.
    assert.strictEqual(req.headers["x-hpack-trailer"], "repeatable-value-for-dynamic-table");
    res.end("hpack");
    return;
  }
  if (req.url === "/live") {
    res.writeHead(201, {"x-live": "yes"});
    res.end("alive");
    return;
  }
  const stream = res.stream;
  if (["/late-end", "/late-end-error", "/abort", "/abort-custom", "/manual-abort", "/closed-error", "/ending", "/finished"].includes(req.url)) {
    const path = req.url;
    const events = [];
    let callbacks = 0;
    let responseFinish = 0, responseClose = 0;
    const ordinary = path === "/manual-abort"
      ? Object.assign(new Error("not a signal cancellation"), {name: "AbortError", code: "ABORT_ERR"})
      : new Error("explicit failure");
    const controller = new AbortController();
    const customReason = new Error("custom abort reason");
    const abort = path === "/abort" || path === "/abort-custom";
    const expectError = abort || ["/late-end-error", "/manual-abort", "/closed-error"].includes(path);
    const expectedCode = abort ? NGHTTP2_CANCEL
      : path === "/late-end-error" || path === "/manual-abort" ? NGHTTP2_INTERNAL_ERROR : NGHTTP2_NO_ERROR;
    stream.on("aborted", () => events.push("aborted"));
    stream.on("error", error => {
      events.push("error");
      if (abort) {
        assert.strictEqual(error.name, "AbortError");
        assert.strictEqual(error.code, "ABORT_ERR");
        assert.strictEqual(error.cause, controller.signal.reason);
      } else assert.strictEqual(error, ordinary);
    });
    stream.on("close", () => {
      events.push("close");
      if (path.startsWith("/late-end")) {
        setImmediate(() => {
          assert.strictEqual(res.end(error => {
            assert.ifError(error);
            callbacks++;
          }), res);
          assert.strictEqual(res.end(error => {
            assert.ifError(error);
            callbacks++;
          }), res);
        });
      }
      setTimeout(() => {
        const expectedEvents = path === "/closed-error" ? ["error", "close"]
          : path === "/ending" || path === "/finished" ? ["close"]
          : expectError ? ["aborted", "error", "close"] : ["aborted", "close"];
        // Node close() itself may emit aborted before destroy(error); ordinary
        // close behavior is not changed by this patch. Assert error/close order.
        assert.strictEqual((path === "/closed-error" ? events.filter(e => e !== "aborted") : events).join(","), expectedEvents.join(","));
        assert.strictEqual(callbacks, path.startsWith("/late-end") ? 2 : 0);
        if (path.startsWith("/late-end")) {
          assert.strictEqual(responseFinish, 1);
          assert.strictEqual(responseClose, 1);
        }
        assert.strictEqual(stream.rstCode, expectedCode);
        console.log("destroyed", path);
      }, 20);
    });
    res.on("finish", () => { responseFinish++; });
    res.on("close", () => { responseClose++; });
    if (abort) {
      addAbortSignal(controller.signal, stream);
      if (path === "/abort-custom") controller.abort(customReason);
      else controller.abort();
    } else if (path === "/closed-error") {
      stream.close();
      stream.destroy(ordinary);
      stream.destroy(new Error("second destroy must not emit"));
    } else if (path === "/ending") {
      stream.end();
      stream.destroy();
    } else if (path === "/finished") {
      stream.on("finish", () => stream.destroy());
      stream.end("done");
    } else stream.destroy(expectError ? ordinary : undefined);
    return;
  }
  // Compatibility end delegates to the raw _final without raw writable state.
  // Cleanup from its finish listener must not report a request abort.
  if (["/compat-finish", "/compat-ending", "/raw-ended-error", "/raw-not-ended-error"].includes(req.url)) {
    const path = req.url;
    const expectedError = path.startsWith("/raw-") ? new Error("explicit lifecycle failure") : undefined;
    const events = [];
    let requestAborts = 0, responseFinishes = 0, responseCloses = 0, callbackCount = 0;
    req.on("aborted", () => { requestAborts++; });
    stream.on("aborted", () => events.push("aborted"));
    stream.on("error", error => {
      assert.strictEqual(error, expectedError);
      events.push("error");
    });
    res.on("finish", () => {
      responseFinishes++;
      if (path === "/compat-finish") stream.destroy();
    });
    res.on("close", () => { responseCloses++; });
    stream.on("close", () => {
      events.push("close");
      setTimeout(() => {
        const expectedEvents = path === "/raw-not-ended-error" ? "aborted,error,close"
          : path === "/raw-ended-error" ? "error,close" : "close";
        assert.strictEqual(events.join(","), expectedEvents);
        assert.strictEqual(requestAborts, path === "/raw-not-ended-error" ? 1 : 0);
        assert.strictEqual(responseFinishes, 1);
        assert.strictEqual(responseCloses, 1);
        assert.strictEqual(callbackCount, path === "/raw-ended-error" ? 1 : 0);
        console.log("destroyed", path);
      }, 20);
    });
    if (path === "/compat-finish") res.end("done");
    else if (path === "/compat-ending") {
      res.end("done");
      stream.destroy();
    } else {
      if (path === "/raw-ended-error") stream.end();
      stream.destroy(expectedError);
      assert.strictEqual(res.end(error => {
        assert.ifError(error);
        callbackCount++;
      }), res);
    }
    return;
  }
  // Preserve the body already admitted to the active uncorked write, but
  // never dispatch the second pending chunk or a still-corked chunk on reset.
  if (["/active-end", "/active-write", "/active-raw-end", "/active-two", "/active-raw-two",
      "/wrapped-destroy", "/wrapped-abort", "/wrapped-only", "/wrapped-active"].includes(req.url)) {
    const path = req.url;
    const callbacks = [];
    let responseClose = 0, responseFinish = 0, streamClose = 0;
    const callback = error => callbacks.push(error?.code || "ok");
    res.on("close", () => { responseClose++; });
    res.on("finish", () => { responseFinish++; });
    stream.on("close", () => {
      streamClose++;
      setTimeout(() => {
        const expected = path === "/active-end" ? ""
          : path === "/active-raw-end" ? "ERR_STREAM_DESTROYED"
          : path === "/active-two" || path === "/active-raw-two" ? "ok,ERR_STREAM_DESTROYED"
          : path === "/wrapped-destroy" || path === "/wrapped-abort" || path === "/wrapped-only"
            ? "ERR_STREAM_DESTROYED" : "ok";
        assert.strictEqual(callbacks.join(","), expected);
        assert.strictEqual(responseClose, 1);
        assert.strictEqual(responseFinish, 1);
        assert.strictEqual(streamClose, 1);
        console.log("destroyed", path);
      }, 20);
    });
    if (path === "/active-end") res.end("a", callback);
    else if (path === "/active-write" || path === "/wrapped-active") res.write("a", callback);
    else if (path === "/active-raw-end") {
      stream.respond();
      stream.end("a", callback);
    } else if (path === "/active-two" || path === "/active-raw-two") {
      const output = path === "/active-two" ? res : stream;
      if (output === stream) stream.respond();
      output.write("a", callback);
      output.write("b", callback);
    } else {
      res.cork();
      res.write("a", callback);
    }
    if (path === "/wrapped-abort") req.on("aborted", () => { res.destroy(); res.uncork(); });
    if (path === "/wrapped-destroy" || path === "/wrapped-only" || path === "/wrapped-active") res.destroy();
    if (path !== "/wrapped-only") stream.destroy();
    if (path === "/wrapped-destroy" || path === "/wrapped-only") res.uncork();
    return;
  }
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
      if (req.url === "/compat-callback") res.destroy();
      else stream.destroy();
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
      assert.strictEqual(callbacks.sort().join(","), req.url === "/error" ? "ended-null,raw,write" : "end,ended-null,raw,write");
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
  // The merged null-chunk validation still wins before the compatibility
  // response has ended, without initiating a header on a destroyed stream.
  assert.throws(() => res.write(null, () => { throw Error("null callback"); }), {code: "ERR_STREAM_NULL_VALUES"});
  assert.strictEqual(res.headersSent, false);
  assert.strictEqual(res.write("after", error => {
    assert.strictEqual(error.code, rejected);
    callbacks.push("write");
  }), false);
  assert.strictEqual(res.end("after", () => callbacks.push("end")), res);
  assert.strictEqual(res.writableEnded, true);
  assert.strictEqual(res.write(null, error => {
    assert.strictEqual(error.code, "ERR_STREAM_WRITE_AFTER_END");
    callbacks.push("ended-null");
  }), false);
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
