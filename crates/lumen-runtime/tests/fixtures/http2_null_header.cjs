const assert = require("node:assert/strict");
const http2 = require("node:http2");

const server = http2.createServer((req, res) => {
  res.setHeader("x-existing", "keep");
  res.setHeader("x-number", 42);
  res.setHeader("x-empty", "");
  const rejectNull = (action, name) => assert.throws(action, {
    code: "ERR_HTTP2_INVALID_HEADER_VALUE",
    message: `Invalid value "null" for header "${name}"`,
  });
  switch (req.url) {
    case "/set":
      rejectNull(() => res.setHeader("X-Invalid", null), "x-invalid");
      rejectNull(() => res.setHeader("X-Existing", null), "x-existing");
      break;
    case "/write":
      rejectNull(() => res.writeHead(201, {
        "x-first": "before", "X-Invalid": null, "x-after": "after",
      }), "x-invalid");
      assert.strictEqual(res.getHeader("x-first"), "before");
      assert.strictEqual(res.hasHeader("x-after"), false);
      rejectNull(() => res.writeHead(202, {"X-Existing": null}), "x-existing");
      break;
    default:
      throw Error("Unexpected test request");
  }
  assert.strictEqual(res.getHeader("x-existing"), "keep");
  assert.strictEqual(res.hasHeader("x-invalid"), false);
  assert.strictEqual(Object.prototype.hasOwnProperty.call(res.getHeaders(), "x-invalid"), false);
  assert.strictEqual(res.headersSent, false);
  assert.strictEqual(res.statusCode, 200);
  // Accept valid arrays without applying scalar null validation to their members.
  res.setHeader("x-array", [null]);
  // The same response can still send successful headers/body after the exception.
  res.writeHead(203, {"x-retry": "yes"});
  assert.strictEqual(res.headersSent, true);
  res.end("ok");
});
server.on("session", session => session.on("close", () => server.close()));
server.listen(0, "127.0.0.1", () => console.log("port", server.address().port));
server.address()?.port;
