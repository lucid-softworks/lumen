const assert = require("node:assert/strict");
const http2 = require("node:http2");
const {Readable, pipeline, isDestroyed} = require("node:stream");
const server = http2.createServer((req, res) => {
  const raw = res.stream, route = req.url;
  const source = new Readable({read() {}});
  const error = new Error("explicit header-only error");
  let rawCloses = 0, responseCloses = 0, responseFinishes = 0;
  let requestAborts = 0, rawAborts = 0, callbackCount = 0, errors = 0, sourceCloses = 0;
  req.on("aborted", () => requestAborts++);
  raw.on("aborted", () => rawAborts++);
  raw.on("error", err => { errors++; assert.strictEqual(err, error); });
  res.on("close", () => responseCloses++);
  res.on("finish", () => responseFinishes++);
  source.on("close", () => sourceCloses++);
  raw.on("close", () => {
    rawCloses++;
    setTimeout(() => {
      assert.strictEqual(rawCloses, 1);
      assert.strictEqual(responseCloses, 1);
      assert.strictEqual(responseFinishes, 1);
      assert.strictEqual(errors, route === "/end-error" ? 1 : 0);
      if (route.startsWith("/close")) {
        // Node close() emits aborted before destroy; Lumen's preexisting
        // ordinary close behavior is not changed. Assert no duplicate.
        assert.ok(requestAborts <= 1);
        assert.strictEqual(rawAborts, requestAborts);
        assert.strictEqual(callbackCount, 1);
        assert.strictEqual(isDestroyed(source), true);
        assert.strictEqual(sourceCloses, 1);
      } else {
        assert.strictEqual(requestAborts, route === "/no-end" ? 1 : 0);
        assert.strictEqual(rawAborts, requestAborts);
        assert.strictEqual(callbackCount, 0);
      }
      assert.strictEqual(raw.rstCode, route === "/end-error" ? 2 : 0);
      console.log("close-destroy", route);
    }, 30);
  });
  if (route.startsWith("/close")) {
    pipeline(source, res, err => {
      assert.strictEqual(err?.code, "ERR_STREAM_PREMATURE_CLOSE");
      callbackCount++;
    });
    raw.on("close", () => {
      const destroy = () => {
        if (route === "/close-raw") raw.destroy();
        else res.destroy();
        res.destroy();
      };
      if (route === "/close-later") setImmediate(destroy);
      else destroy();
    });
    raw.close();
  } else {
    raw.respond({":status": 200}, {endStream: route !== "/no-end"});
    raw.destroy(route === "/end-error" ? error : undefined);
  }
});
server.on("session", session => session.on("close", () => server.close()));
server.listen(0, "127.0.0.1", () => console.log("port", server.address().port));
server.address()?.port;
