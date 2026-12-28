const assert = require("node:assert/strict");
const http2 = require("node:http2");
const {Readable, PassThrough, pipeline, finished, isDestroyed, isErrored} = require("node:stream");

const server = http2.createServer((req, res) => {
  const raw = res.stream;
  const route = req.url;
  const reason = new Error("pipeline source failure");
  const source = new Readable({read() {}});
  let afterCallbackCount = 0, sourceEnds = 0;
  let callbackCount = 0, responseErrors = 0, rawErrors = 0;
  let responseFinishes = 0, responseCloses = 0, sourceCloses = 0;
  const manual = route.startsWith("/manual");
  const sourceError = route === "/source-error" || route === "/source-error-transform" || route === "/setup-source-error" || route === "/generator-source-error" || route === "/generator-throw";
  const hasError = (sourceError && route !== "/setup-source-error") || ["/response-error", "/raw-error", "/manual-response", "/manual-raw", "/manual-before-after", "/raw-listener", "/pre-reset-error-eof"].includes(route) && route !== "/setup-source-error";
  const success = ["/normal", "/normal-transform", "/normal-iterable", "/source-end-handler", "/source-end-later", "/already-ended", "/normal-generator", "/normal-generator-transform"].includes(route);
  const openSource = !manual && !success;
  const callback = err => {
    callbackCount++;
    if (sourceError) assert.strictEqual(err, reason);
    else if (openSource) assert.strictEqual(err?.code, "ERR_STREAM_PREMATURE_CLOSE");
    else assert.ifError(err);
  };
  const listenRawError = route === "/raw-listener" || route === "/manual-raw" || route === "/source-error-transform" || route === "/manual-before-after";
  if (listenRawError) raw.on("error", err => {
    assert.strictEqual(err, reason);
    rawErrors++;
  });
  res.on("error", () => responseErrors++);
  res.on("finish", () => responseFinishes++);
  res.on("close", () => responseCloses++);
  source.on("close", () => sourceCloses++);
  source.on("end", () => sourceEnds++);
  const verify = () => setTimeout(() => {
    assert.strictEqual(callbackCount, 1);
    assert.strictEqual(afterCallbackCount, route === "/manual-before-after" ? 1 : 0);
    if (route.startsWith("/normal-generator")) {
      assert.strictEqual(isDestroyed(source), true);
      assert.strictEqual(sourceCloses, 1);
      assert.strictEqual(sourceEnds, 0);
    }
    assert.strictEqual(responseErrors, 0);
    assert.strictEqual(rawErrors, listenRawError ? 1 : 0);
    assert.strictEqual(responseFinishes, 1);
    // The existing Lumen normal-success response does not emit close; only
    // assert reset close here, not unrelated normal-completion lifecycle.
    if (!route.startsWith("/normal") && route !== "/response-end")
      assert.strictEqual(responseCloses, 1);
    assert.strictEqual(raw.rstCode, hasError ? 2 : 0);
    if (openSource && route !== "/open-iterable") {
      assert.strictEqual(isDestroyed(source), true);
      assert.strictEqual(sourceCloses, 1);
    }
    console.log("pipeline", route);
  }, route === "/open-iterable" ? 100 : 20);
  raw.on("close", verify);

  if (manual) {
    finished(res, callback);
    if (route === "/manual-response") res.destroy(reason);
    else raw.destroy(reason);
    if (route === "/manual-before-after") {
      assert.strictEqual(isErrored(res), false);
      finished(res, error => { assert.ifError(error); afterCallbackCount++; });
      res.end();
    }
    return;
  }
  if (route === "/pre-reset-eof" || route === "/pre-reset-error-eof") {
    res.destroy(route === "/pre-reset-error-eof" ? reason : undefined);
    source.push(null);
  } else if (route === "/pre-reset-open") res.destroy();
  else if (route === "/setup-reset-eof" || route === "/setup-reset-open" || route === "/setup-source-error") {
    res.on("pipe", () => {
      res.destroy();
      if (route === "/setup-source-error") source.destroy(reason);
    });
    if (route === "/setup-reset-eof") source.push(null);
  } else if (route === "/ended-before-reset" || route === "/setup-ended-reset") {
    source.resume();
    source.on("end", () => {
      if (route === "/ended-before-reset") res.destroy();
      else res.on("pipe", () => res.destroy());
      pipeline(source, res, callback);
    });
    source.push(null);
    return;
  }
  if (route === "/source-end-handler") source.on("end", () => raw.destroy());
  if (route === "/prequeued" || route === "/already-ended") {
    source.resume();
    source.push(null);
    if (route === "/already-ended") {
      source.on("end", () => {
        pipeline(source, res, callback);
        raw.destroy();
      });
      return;
    }
  }
  if (route.startsWith("/normal-generator") || route.startsWith("/generator-")) {
    const one = async function* (input) {
      for await (const chunk of input) {
        yield chunk;
        if (route === "/generator-throw") throw reason;
        break;
      }
    };
    if (route === "/normal-generator-transform") pipeline(source, one, new PassThrough(), res, callback);
    else pipeline(source, one, res, callback);
    if (route === "/generator-source-error") source.destroy(reason);
    else source.push("one");
    return;
  }
  if (route === "/normal-transform" || route === "/source-error-transform")
    pipeline(source, new PassThrough(), res, callback);
  else if (route === "/normal-iterable") pipeline(["body"], res, callback);
  else if (route === "/open-iterable") {
    // A finite async iterator pauses until after teardown. Completion of the
    // already closed destination must not turn into success.
    pipeline(Readable.from((async function*() {
      await new Promise(resolve => setTimeout(resolve, 40));
      yield "late";
    })()), res, callback);
  } else pipeline(source, res, callback);

  switch (route) {
    case "/source-error":
    case "/source-error-transform": source.destroy(reason); break;
    case "/response-error":
    case "/raw-listener": res.destroy(reason); break;
    case "/raw-error": raw.destroy(reason); break;
    case "/response-plain":
    case "/open-iterable": res.destroy(); break;
    case "/response-end": res.end(); break;
    case "/source-eof-reset": source.push(null); raw.destroy(); break;
    case "/prequeued": raw.destroy(); break;
    case "/source-end-handler": source.push(null); break;
    case "/source-end-later": source.push(null); queueMicrotask(() => raw.destroy()); break;
    case "/normal":
    case "/normal-transform": source.push("body"); source.push(null); break;
  }
});
server.on("session", session => session.on("close", () => server.close()));
server.listen(0, "127.0.0.1", () => console.log("port", server.address().port));
server.address()?.port;
