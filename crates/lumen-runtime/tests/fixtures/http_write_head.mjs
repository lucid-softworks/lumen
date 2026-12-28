import assert from "node:assert/strict";
import { ServerResponse } from "node:http";

for (const code of [99, 1000, -0.1, "bad", NaN, undefined]) {
  const res = new ServerResponse({ method: "GET" });
  res.statusCode = 202;
  res.statusMessage = "Queued";
  res.setHeader("X-State", "original");
  assert.throws(() => res.writeHead(code, "Invalid", { "X-State": "changed" }), {
    name: "RangeError",
    code: "ERR_HTTP_INVALID_STATUS_CODE",
    message: "Invalid status code: " + code,
  });
  assert.equal(res.headersSent, false);
  assert.equal(res.statusCode, 202);
  assert.equal(res.statusMessage, "Queued");
  assert.equal(res.getHeader("X-State"), "original");
  assert.equal(res.writeHead(200), res);
  assert.equal(res.headersSent, true);
}

assert.equal(ServerResponse.prototype.writeHeader, ServerResponse.prototype.writeHead);
for (const [input, expected] of [[100, 100], [999, 999], [" 201 ", 201], [202.9, 202]]) {
  const res = new ServerResponse({ method: "GET" });
  assert.equal(res.writeHeader(input), res);
  assert.equal(res.statusCode, expected);
  if (expected === 201) assert.equal(res.statusMessage, "Created");
}

// Implicit headers must fail inside the handler, before the stream queues any data.
for (const code of [99, undefined, 0]) {
  for (const send of [res => res.write("x"), res => res.end("x"), res => res.end()]) {
    const res = new ServerResponse({ method: "GET" });
    res.statusCode = code;
    assert.throws(() => send(res), { name: "RangeError", code: "ERR_HTTP_INVALID_STATUS_CODE" });
    assert.equal(res.headersSent, false);
    res.statusCode = 500;
    assert.equal(res.end("caught"), res);
    assert.equal(res.headersSent, true);
  }
}
