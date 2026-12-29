import assert from "node:assert";
import http from "node:http";

const badArg = { name: "TypeError", code: "ERR_INVALID_ARG_TYPE" };
const badNull = { name: "TypeError", code: "ERR_STREAM_NULL_VALUES" };

let failure;
const serverResults = [];
const server = http.createServer((req, res) => {
  req.resume();
  const path = req.url;

  try {
    if (path === "/write-view") {
      assert.throws(() => res.write(new Uint16Array([120])), badArg);
      assert.equal(res.headersSent, false);
      res.end();
      serverResults.push(path);
      return;
    }
    if (path === "/write-dataview") {
      assert.throws(() => res.write(new DataView(new ArrayBuffer(1))), badArg);
      assert.equal(res.headersSent, false);
      res.end();
      serverResults.push(path);
      return;
    }
    if (path === "/write-null") {
      assert.throws(() => res.write(null), badNull);
      assert.equal(res.headersSent, false);
      res.end();
      serverResults.push(path);
      return;
    }
    if (path === "/end-view") {
      assert.throws(() => res.end(new Uint16Array([120])), badArg);
      assert.equal(res.headersSent, false);
      res.end();
      serverResults.push(path);
      return;
    }
    if (path === "/end-dataview") {
      assert.throws(() => res.end(new DataView(new ArrayBuffer(1))), badArg);
      assert.equal(res.headersSent, false);
      res.end();
      serverResults.push(path);
      return;
    }
    if (path === "/end-zero") {
      res.end(0);
      assert.equal(res.headersSent, true);
      serverResults.push(path);
      return;
    }
    if (path === "/end-false") {
      res.end(false);
      assert.equal(res.headersSent, true);
      serverResults.push(path);
      return;
    }
    if (path === "/end-empty-bad-enc") {
      res.end("", "no-such-encoding");
      assert.equal(res.headersSent, true);
      serverResults.push(path);
      return;
    }
    res.end();
  } catch (error) {
    failure = error;
    res.end();
  }
});

await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
const options = { host: "127.0.0.1", port: server.address().port, method: "POST", agent: false };

const sendPath = (path) =>
  new Promise((resolve, reject) => {
    const req = http.request({ ...options, path }, (res) => {
      res.resume();
      res.on("end", resolve);
    });
    req.on("error", reject);
    req.end();
  });

try {
  const paths = [
    "/write-view",
    "/write-dataview",
    "/write-null",
    "/end-view",
    "/end-dataview",
    "/end-zero",
    "/end-false",
    "/end-empty-bad-enc",
  ];
  for (const path of paths) await sendPath(path);
  if (failure) throw failure;
  assert.deepStrictEqual(serverResults, paths);

  {
    const res = new http.ServerResponse(null);
    res.on("error", () => {});
    res.destroy();
    let cbError;
    assert.equal(res.write("x", (err) => { cbError = err; }), false);
    assert.equal(res.headersSent, false);
    await new Promise((resolve) => queueMicrotask(resolve));
    assert.equal(cbError?.code, "ERR_STREAM_DESTROYED");
  }
  {
    const res = new http.ServerResponse(null);
    res.on("error", () => {});
    res.destroy();
    assert.equal(res.end("x"), res);
    assert.equal(res.writableEnded, true);
    assert.equal(res.headersSent, false);
    assert.equal(res.end(), res);
    assert.equal(res.headersSent, false);
    let cbError;
    assert.equal(res.write("y", (err) => { cbError = err; }), false);
    assert.equal(res.headersSent, false);
    await new Promise((resolve) => queueMicrotask(resolve));
    assert.equal(cbError?.code, "ERR_STREAM_WRITE_AFTER_END");
  }
  {
    const res = new http.ServerResponse(null);
    res.on("error", () => {});
    res.destroy();
    assert.equal(res.end(), res);
    assert.equal(res.writableEnded, true);
    assert.equal(res.headersSent, true);
  }

  for (const chunk of [new Uint16Array([120]), new DataView(new ArrayBuffer(1))]) {
    const req = http.request(options);
    req.on("error", () => {});
    assert.throws(() => req.write(chunk), badArg);
    assert.equal(req.headersSent, false);
    assert.throws(() => req.end(chunk), badArg);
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

  for (const [chunk, enc] of [[0, undefined], [false, undefined], ["", "no-such-encoding"]]) {
    const req = http.request(options);
    const done = new Promise((resolve, reject) => {
      req.on("error", reject);
      req.on("response", (res) => { res.resume(); res.on("end", resolve); });
    });
    assert.equal(req.end(chunk, enc), req);
    assert.equal(req.headersSent, true);
    await done;
  }

  {
    const req = http.request(options);
    req.on("error", () => {});
    req.destroy();
    let cbError;
    assert.equal(req.write("x", (err) => { cbError = err; }), false);
    assert.equal(req.headersSent, false);
    await new Promise((resolve) => queueMicrotask(resolve));
    assert.equal(cbError?.code, "ERR_STREAM_DESTROYED");
  }
  {
    const req = http.request(options);
    req.on("error", () => {});
    req.destroy();
    assert.equal(req.end("x"), req);
    assert.equal(req.writableEnded, true);
    assert.equal(req.headersSent, false);
    assert.equal(req.end(), req);
    assert.equal(req.headersSent, false);
    let cbError;
    assert.equal(req.write("y", (err) => { cbError = err; }), false);
    assert.equal(req.headersSent, false);
    await new Promise((resolve) => queueMicrotask(resolve));
    assert.equal(cbError?.code, "ERR_STREAM_WRITE_AFTER_END");
  }
} finally {
  server.close();
}
