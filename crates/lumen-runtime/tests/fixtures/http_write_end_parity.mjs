import assert from "node:assert/strict";
import http from "node:http";

const badType = { name: "TypeError", code: "ERR_INVALID_ARG_TYPE" };
const badNull = { name: "TypeError", code: "ERR_STREAM_NULL_VALUES" };

let serverFailure = null;
const server = http.createServer((req, res) => {
  req.resume();
  try {
    if (req.url === "/res-views") {
      for (const bad of [new Uint16Array([120]), new DataView(new ArrayBuffer(1)), 0, false, undefined]) {
        assert.throws(() => res.write(bad), badType);
        assert.equal(res.headersSent, false);
      }
      assert.throws(() => res.write(null), badNull);
      assert.equal(res.headersSent, false);
      for (const bad of [new Uint16Array([120]), new DataView(new ArrayBuffer(1))]) {
        assert.throws(() => res.end(bad), badType);
        assert.equal(res.headersSent, false);
      }
      res.setHeader("x-recovered", "yes");
      assert.equal(res.write(new Uint8Array([111, 107])), true);
      assert.equal(res.headersSent, true);
      res.end();
      return;
    }
    if (req.url === "/res-end-zero") {
      let called = false;
      assert.equal(res.end(0, () => { called = true; }), res);
      assert.equal(res.headersSent, true);
      res.once("finish", () => assert.equal(called, true));
      return;
    }
    if (req.url === "/res-end-false") {
      assert.equal(res.end(false), res);
      assert.equal(res.headersSent, true);
      return;
    }
    if (req.url === "/res-end-empty-badenc") {
      assert.equal(res.end("", "no-such-encoding"), res);
      assert.equal(res.headersSent, true);
      return;
    }
    res.end("ok");
  } catch (error) {
    serverFailure = error;
    if (!res.writableEnded) res.end();
  }
});

await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
const options = { host: "127.0.0.1", port: server.address().port, method: "POST", agent: false };

const request = (path) =>
  new Promise((resolve, reject) => {
    const req = http.request({ ...options, path }, (res) => {
      let body = "";
      res.on("data", (chunk) => { body += chunk; });
      res.on("end", () => resolve({ status: res.statusCode, headers: res.headers, body }));
    });
    req.on("error", reject);
    req.end();
  });

try {
  // ServerResponse chunk validation, falsy end(), and empty end() with unknown encoding.
  {
    const reply = await request("/res-views");
    assert.equal(serverFailure, null);
    assert.equal(reply.headers["x-recovered"], "yes");
    assert.equal(reply.body, "ok");
  }
  for (const path of ["/res-end-zero", "/res-end-false", "/res-end-empty-badenc"]) {
    const reply = await request(path);
    assert.equal(serverFailure, null);
    assert.equal(reply.body, "", path);
  }

  // Destroyed ServerResponse: write() drops valid chunks with ERR_STREAM_DESTROYED,
  // end(chunk) marks writableEnded while keeping headersSent false, and a fresh
  // end()/end(0) still fixes headersSent.
  {
    const res = new http.ServerResponse({ method: "POST", httpVersionMajor: 1, httpVersionMinor: 1 });
    res.on("error", () => {});
    res.destroy();
    assert.throws(() => res.write({}), badType);
    assert.equal(res.headersSent, false);
    const err = await new Promise((resolve) => {
      assert.equal(res.write("x", resolve), false);
    });
    assert.equal(err?.code, "ERR_STREAM_DESTROYED");
    assert.equal(res.headersSent, false);
    assert.equal(res.end("x"), res);
    assert.equal(res.writableEnded, true);
    assert.equal(res.headersSent, false);
    const afterEndErr = await new Promise((resolve) => {
      assert.equal(res.write("y", resolve), false);
    });
    assert.equal(afterEndErr?.code, "ERR_STREAM_WRITE_AFTER_END");
    assert.equal(res.headersSent, false);
    assert.equal(res.end(0), res);
    assert.equal(res.headersSent, false);

    const resEmpty = new http.ServerResponse({ method: "POST", httpVersionMajor: 1, httpVersionMinor: 1 });
    resEmpty.on("error", () => {});
    resEmpty.destroy();
    assert.equal(resEmpty.end(0), resEmpty);
    assert.equal(resEmpty.writableEnded, true);
    assert.equal(resEmpty.headersSent, true);
  }

  // ClientRequest chunk validation, falsy end(), and empty end() with unknown encoding.
  for (const bad of [new Uint16Array([120]), new DataView(new ArrayBuffer(1)), 0, false, undefined]) {
    const req = http.request(options);
    req.on("error", () => {});
    assert.throws(() => req.write(bad), badType);
    assert.equal(req.headersSent, false);
    req.destroy();
  }
  {
    const req = http.request(options);
    req.on("error", () => {});
    assert.throws(() => req.write(null), badNull);
    assert.equal(req.headersSent, false);
    req.destroy();
  }
  for (const bad of [new Uint16Array([120]), new DataView(new ArrayBuffer(1))]) {
    const req = http.request(options);
    req.on("error", () => {});
    assert.throws(() => req.end(bad), badType);
    assert.equal(req.headersSent, false);
    req.destroy();
  }
  for (const call of [
    (req) => req.end(0),
    (req) => req.end(false),
    (req) => req.end("", "no-such-encoding"),
  ]) {
    const req = http.request(options);
    const done = new Promise((resolve, reject) => {
      req.on("error", reject);
      req.on("response", (res) => { res.resume(); res.on("end", resolve); });
    });
    assert.equal(call(req), req);
    assert.equal(req.headersSent, true);
    await done;
  }

  // Destroyed and aborted ClientRequest: write() returns false and invokes callback
  // with ERR_STREAM_DESTROYED; end(chunk) marks writableEnded while leaving
  // headersSent false; a fresh end()/end(0) fixes headersSent.
  for (const stop of ["destroy", "abort"]) {
    const req = http.request(options);
    req.on("error", () => {});
    req[stop]();
    assert.throws(() => req.write({}), badType);
    assert.equal(req.headersSent, false);
    const err = await new Promise((resolve) => {
      assert.equal(req.write("x", resolve), false);
    });
    assert.equal(err?.code, "ERR_STREAM_DESTROYED");
    assert.equal(req.headersSent, false);
    assert.equal(req.end("x"), req);
    assert.equal(req.writableEnded, true);
    assert.equal(req.headersSent, false);
    const afterEndErr = await new Promise((resolve) => {
      assert.equal(req.write("y", resolve), false);
    });
    assert.equal(afterEndErr?.code, "ERR_STREAM_WRITE_AFTER_END");
    assert.equal(req.headersSent, false);
    assert.equal(req.end(0), req);
    assert.equal(req.headersSent, false);

    const reqEmpty = http.request(options);
    reqEmpty.on("error", () => {});
    reqEmpty[stop]();
    assert.equal(reqEmpty.end(0), reqEmpty);
    assert.equal(reqEmpty.writableEnded, true);
    assert.equal(reqEmpty.headersSent, true);
  }
} finally {
  server.close();
}
