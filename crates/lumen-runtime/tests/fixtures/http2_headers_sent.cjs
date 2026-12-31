const assert = require("node:assert/strict");
const http2 = require("node:http2");
const server = http2.createServer((req, res) => {
  assert.strictEqual(res.headersSent, false);
  res.setHeader("x-early", "before");
  res.setHeader("x-removed", "remove");
  res.removeHeader("x-removed");
  switch (req.url) {
    case "/head": res.writeHead(201); break;
    case "/write": res.write("part"); break;
    case "/end": res.end("done"); break;
    case "/flush": res.flushHeaders(); break;
    case "/stream": res.stream.respond({ ":status": 202, "x-early": "wire" }); break;
    case "/cork": res.cork(); res.write("part"); break;
    case "/invalid":
      assert.throws(() => res.write("part", "invalid-encoding"), { code: "ERR_UNKNOWN_ENCODING" });
      break;
  }
  assert.strictEqual(res.headersSent, true);
  const status = res.statusCode;
  for (const act of [() => res.setHeader(1, "x"), () => res.removeHeader(1)])
    assert.throws(act, { code: "ERR_INVALID_ARG_TYPE" });
  for (const act of [
    () => res.setHeader("x-late", "1"),
    () => res.removeHeader("x-early"),
    () => res.writeHead(404, { "x-late": "1" }),
  ]) assert.throws(act, { code: "ERR_HTTP2_HEADERS_SENT" });
  assert.strictEqual(res.getHeader("x-early"), "before");
  assert.strictEqual(res.hasHeader("x-late"), false);
  assert.strictEqual(res.statusCode, status);
  assert.strictEqual(res.flushHeaders(), undefined);
  console.log("guards", req.url);
  if (req.url === "/cork") res.uncork();
  if (req.url !== "/end") res.end("done");
});
server.on("session", session => session.on("close", () => server.close()));
server.listen(0, "127.0.0.1", () => console.log("port", server.address().port));
server.address()?.port;
