// Once the head is sent, a response rejects every header write, as in Node.
import assert from "node:assert";
import http from "node:http";

const sent = (verb) => ({
  code: "ERR_HTTP_HEADERS_SENT",
  message: `Cannot ${verb} headers after they are sent to the client`,
});
const badName = { name: "TypeError", code: "ERR_INVALID_ARG_TYPE" };

function assertSealed(res) {
  for (const [verb, call] of [
    ["write", () => res.writeHead(200)],
    ["write", () => res.writeHead(500, "No", { "x-late": "1" })],
    ["write", () => res.writeHead(200, [["x-late", "1"]])],
    ["write", () => res.writeHead(200, ["x-late", "1"])],
    ["write", () => res.writeHead(99)],
    ["set", () => res.setHeader("x-late", "1")],
    ["set", () => res.setHeader("bad name", "1")],
    ["set", () => res.setHeader("x-late", undefined)],
    ["set", () => res.setHeaders(new Map([["x-late", "1"]]))],
    ["set", () => res.setHeaders(new Map())],
    ["set", () => res.setHeaders({})],
    ["append", () => res.appendHeader("x-kept", "2")],
    ["append", () => res.appendHeader("x-late", "1")],
    ["append", () => res.appendHeader("bad name", "1")],
    ["remove", () => res.removeHeader("x-kept")],
    ["remove", () => res.removeHeader("x-missing")],
  ]) assert.throws(call, sent(verb), String(call));
  assert.equal(res.getHeader("x-kept"), "1");
  assert.equal(res.hasHeader("x-late"), false);
}

// The argument type is checked before the header state.
function assertNameTypes(message) {
  for (const name of [undefined, null, 5, ["x-kept"]]) {
    assert.throws(() => message.removeHeader(name), badName);
    assert.throws(() => message.getHeader(name), badName);
    assert.throws(() => message.hasHeader(name), badName);
  }
}

// Each way of sending the head, with the status and body the client must get.
const senders = {
  writeHead: [(res) => res.writeHead(201), 201, ""],
  write: [(res) => res.write("a"), 200, "a"],
  corkedWrite: [(res) => { res.cork(); res.write("a"); }, 200, "a"],
  flushHeaders: [(res) => res.flushHeaders(), 200, ""],
  end: [(res) => res.end(), 200, ""],
  endChunk: [(res) => res.end("b"), 200, "b"],
};

// What the request handler saw, reported to the client side of the test.
let failure, finished;
const server = http.createServer((req, res) => {
  // Reports the request as it arrived. "/late" is a path assigned too late to be sent.
  if (req.url === "/echo" || req.url === "/late")
    return res.end(`${req.method} ${req.url} ${req.headers.host} ${req.headers["x-test"]}`);
  finished = new Promise((resolve) => res.on("finish", () => resolve(req.socket._httpMessage)));
  try {
    assert.equal(req.socket._httpMessage, res);
    assertNameTypes(res);
    if (req.url === "/direct") {
      // With no header set before it, writeHead() sends its fields without storing them.
      res.writeHead(203, { "x-direct": "yes", "set-cookie": ["a=1", "b=2"] });
      assert.equal(res.getHeader("x-direct"), undefined, "getHeader() of a direct field");
      assert.equal(res.hasHeader("x-direct"), false);
      assert.deepStrictEqual(res.getHeaderNames(), []);
      assert.throws(() => res.setHeader("x-direct", "late"), sent("set"));
      res.statusCode = 500;
      res.end("c");
      return;
    }
    res.setHeader("x-kept", "1");
    const cookies = ["a=1"];
    res.setHeader("set-cookie", cookies);
    if (req.url === "/recover") {
      // A rejected writeHead() sends nothing, so the response can still be changed.
      assert.throws(() => res.writeHead(200, { "bad name": "1" }), { code: "ERR_INVALID_HTTP_TOKEN" });
      assert.equal(res.headersSent, false);
      res.removeHeader("x-kept");
      res.writeHead(202, { "x-kept": "1" });
      res.end();
    } else {
      const [send, status] = senders[req.url.slice(1)];
      send(res);
      assert.equal(res.headersSent, true);
      assertSealed(res);
      assertNameTypes(res);
      assert.equal(res.statusCode, status);
      // Assigning the status line late is allowed, and changes nothing on the wire.
      res.statusCode = 500;
      res.statusMessage = "Late";
      // Nor does changing an array that was passed to setHeader().
      cookies.push("late=1");
      res.flushHeaders();
      res.end();
      assertSealed(res);
    }
  } catch (error) {
    failure = error;
    res.end();
  }
});

await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
const options = { host: "127.0.0.1", port: server.address().port, agent: false };
const handled = async () => {
  if (failure) throw failure;
  assert.equal(await finished, null);
};
const read = (req) => new Promise((resolve, reject) => {
  req.on("error", reject);
  req.on("response", (res) => {
    let body = "";
    res.on("data", (chunk) => (body += chunk));
    res.on("end", () => resolve({ res, body }));
  });
});

try {
  for (const [path, status, body] of [
    ...Object.entries(senders).map(([name, [, status, body]]) => [name, status, body]),
    ["recover", 202, ""],
  ]) {
    const reply = await read(http.get({ ...options, path: "/" + path }));
    await handled();
    assert.equal(reply.res.statusCode, status, path);
    assert.notEqual(reply.res.statusMessage, "Late", path);
    assert.equal(reply.res.headers["x-kept"], "1", path);
    assert.equal(reply.res.headers["x-late"], undefined, path);
    assert.deepStrictEqual(reply.res.headers["set-cookie"], ["a=1"], path);
    assert.equal(reply.body, body, path);
  }

  const direct = await read(http.get({ ...options, path: "/direct" }));
  await handled();
  assert.equal(direct.res.statusCode, 203);
  assert.equal(direct.res.headers["x-direct"], "yes", "a direct field reaches the client");
  assert.deepStrictEqual(direct.res.headers["set-cookie"], ["a=1", "b=2"]);
  assert.equal(direct.body, "c");

  // A client request shares the header methods.
  for (const send of [(req) => req.flushHeaders(), (req) => req.write("x"), (req) => req.end()]) {
    const req = http.request({ ...options, method: "POST", path: "/writeHead" });
    const reply = read(req);
    req.setHeader("x-kept", "1");
    assertNameTypes(req);
    send(req);
    for (const [verb, call] of [
      ["set", () => req.setHeader("x-late", "1")],
      ["set", () => req.setHeaders(new Map([["x-late", "1"]]))],
      ["append", () => req.appendHeader("x-kept", "2")],
      ["remove", () => req.removeHeader("x-kept")],
    ]) assert.throws(call, sent(verb), String(call));
    assert.equal(req.getHeader("x-kept"), "1");
    req.end();
    await reply;
    await handled();
  }

  // A rejected first write() or end() accepts nothing, so the headers can still be changed.
  for (const method of ["write", "end"]) {
    const req = http.request({ ...options, method: "POST", path: "/echo" });
    const reply = read(req);
    assert.throws(() => req[method]({}), { code: "ERR_INVALID_ARG_TYPE" }, method);
    // The chunk is checked before the encoding.
    assert.throws(() => req[method]({}, "no-such-encoding"), { code: "ERR_INVALID_ARG_TYPE" }, method);
    assert.equal(req.headersSent, false, method);
    req.setHeader("X-Test", "retry");
    req.end();
    assert.equal((await reply).body, `POST /echo ${options.host}:${options.port} retry`, method);
  }

  // An unknown encoding is different: Node has fixed the headers by the time it reports it.
  {
    const req = http.request({ ...options, method: "POST", path: "/echo" });
    const reply = read(req);
    assert.throws(() => req.write("x", "no-such-encoding"), { code: "ERR_UNKNOWN_ENCODING" });
    assert.equal(req.headersSent, true);
    assert.throws(() => req.setHeader("X-Test", "late"), sent("set"));
    req.end();
    assert.equal((await reply).body, `POST /echo ${options.host}:${options.port} undefined`);
  }
  // end() fixes them too. Node does not throw here and fails once it flushes, so the
  // request is destroyed before that.
  {
    const req = http.request({ ...options, method: "POST", path: "/echo" });
    req.on("error", () => {});
    try {
      req.end("x", "no-such-encoding");
    } catch (error) {
      assert.equal(error.code, "ERR_UNKNOWN_ENCODING");
    }
    assert.equal(req.headersSent, true, "end");
    assert.throws(() => req.setHeader("X-Test", "late"), sent("set"));
    req.destroy();
  }

  // A chunk written to a destroyed or aborted request is dropped before the headers are fixed.
  // end() without a chunk still fixes them.
  for (const stop of ["destroy", "abort"]) {
    for (const [call, fixes] of [
      [(req) => req.write("x"), false],
      [(req) => req.end("x"), false],
      [(req) => req.end(), true],
      [(req) => req.end(""), true],
      [(req) => req.end(() => {}), true],
    ]) {
      const req = http.request({ ...options, method: "POST", path: "/echo" });
      req.on("error", () => {});
      req[stop]();
      call(req);
      assert.equal(req.headersSent, fixes, `${stop}, ${call}`);
    }
  }

  // The first write(), flushHeaders() or end() fixes what a client request sends. Changing a
  // header's value array, the request line or the destination afterwards does not reach the wire.
  const change = (req, values) => {
    values.push("late");
    req.method = "PUT";
    req.path = "/late";
    req.protocol = "ftp:";
    req.host = "invalid.invalid";
    req.port = 1;
  };
  const fixers = {
    write: ["POST", (req) => req.write("x")],
    flushHeaders: ["POST", (req) => req.flushHeaders()],
    end: ["GET", (req) => req.end()],
  };
  // A lookup option makes the client resolve the name itself, before either transport.
  const looked = [];
  const lookup = (name, opts, cb) => {
    looked.push(name);
    if (opts.all) cb(null, [{ address: "127.0.0.1", family: 4 }]);
    else cb(null, "127.0.0.1", 4);
  };
  for (const route of [{}, { host: "lumen.test", lookup }]) {
    const authority = `${route.host ?? options.host}:${options.port}`;
    for (const [name, [method, send]] of Object.entries(fixers)) {
      const values = ["first"];
      const req = http.request({ ...options, ...route, method, path: "/echo" });
      const reply = read(req);
      req.setHeader("X-Test", values);
      send(req);
      change(req, values);
      if (name !== "end") req.end();
      assert.equal((await reply).body, `${method} /echo ${authority} first`, name);
    }

    // An Upgrade request takes another transport, and adds its own Host header. write() is
    // left out because an Upgrade request with a body is not supported.
    for (const name of ["flushHeaders", "end"]) {
      const upgraded = new Promise((resolve) => server.once("upgrade", (req, socket) => {
        socket.end("HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: x\r\n\r\n");
        resolve([req.method, req.url, req.headers.host, req.headers["x-test"]]);
      }));
      const values = ["first"];
      const req = http.request({ ...options, ...route, path: "/echo", headers: { Connection: "Upgrade", Upgrade: "x" } });
      const switched = new Promise((resolve, reject) => {
        req.on("error", reject);
        req.on("upgrade", (_res, socket) => { socket.destroy(); resolve(); });
        req.on("response", (res) => reject(new Error(`no upgrade: ${res.statusCode}`)));
      });
      req.setHeader("X-Test", values);
      fixers[name][1](req);
      change(req, values);
      if (name !== "end") req.end();
      await switched;
      assert.deepStrictEqual(await upgraded, ["GET", "/echo", authority, "first"], name);
    }
  }
  assert.deepStrictEqual(looked, Array(5).fill("lumen.test"));
} finally {
  server.close();
}
console.log("ok");
