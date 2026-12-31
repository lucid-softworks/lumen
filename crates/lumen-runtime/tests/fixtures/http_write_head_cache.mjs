import assert from "node:assert";
import http from "node:http";

function checkCache(res, stored, expected) {
  const names = res.getHeaderNames();
  assert.deepStrictEqual(names, stored ? Object.keys(expected) : []);
  assert.deepStrictEqual(res.getRawHeaderNames().map(name => name.toLowerCase()), names);
  assert.deepStrictEqual(Object.assign({}, res.getHeaders()), stored ? expected : {});
  for (const name of Object.keys(expected)) {
    assert.strictEqual(res.hasHeader(name.toUpperCase()), stored);
    assert.deepStrictEqual(res.getHeader(name.toUpperCase()), stored ? expected[name] : undefined);
  }
}

function prepare(res, mode) {
  if (mode === "set") res.setHeader("X-Before", "before");
  if (mode === "removed") {
    res.setHeader("X-Before", "before");
    res.removeHeader("X-Before");
  }
  if (mode === "append") res.appendHeader("X-Before", "before");
  if (mode === "override") res.setHeader("x-DIRECT", "old");
  if (mode === "empty") res.setHeaders(new Map());
  if (mode === "invalid") {
    assert.throws(() => res.setHeader("X-Before", undefined), { code: "ERR_HTTP_INVALID_HEADER_VALUE" });
    res.removeHeader("missing");
  }
}

const modes = ["none", "set", "removed", "append", "override", "empty", "invalid"];
function stored(mode) { return mode === "set" || mode === "removed" || mode === "append" || mode === "override"; }
function expected(mode, direct) {
  const headers = {};
  if (mode === "set" || mode === "append") headers["x-before"] = "before";
  if (mode === "override") headers["x-direct"] = "old";
  if (direct) headers["x-direct"] = "yes";
  return headers;
}

for (const mode of modes) {
  const res = new http.ServerResponse({ method: "GET" });
  prepare(res, mode);
  // Invalid fresh status must fail before changing the reason phrase or cache.
  assert.throws(() => res.writeHead(99, "Invalid", { "X-Direct": "bad" }),
    { code: "ERR_HTTP_INVALID_STATUS_CODE" });
  assert.strictEqual(res.headersSent, false);
  assert.strictEqual(res.statusCode, 200);
  checkCache(res, stored(mode), expected(mode, false));
  assert.strictEqual(res.writeHead(201.9, "Custom", { "X-Direct": "yes" }), res);
  assert.strictEqual(res.headersSent, true);
  assert.throws(() => res.setHeader("Late", "no"));
  assert.throws(() => res.writeHead(202), { code: "ERR_HTTP_HEADERS_SENT" });
  assert.throws(() => res.writeHead(202, { "X-Late": "no" }), { code: "ERR_HTTP_HEADERS_SENT" });
  assert.throws(() => res.writeHead(99, "Invalid", { "X-Direct": "bad" }),
    { code: "ERR_HTTP_HEADERS_SENT" });
  assert.throws(() => res.writeHeader(99), { code: "ERR_HTTP_HEADERS_SENT" });
  assert.strictEqual(res.statusCode, 201);
  assert.strictEqual(res.statusMessage, "Custom");
  checkCache(res, stored(mode), expected(mode, true));
}
for (const mode of modes) {
  const res = new http.ServerResponse({ method: "GET" });
  prepare(res, mode);
  assert.throws(() => res.writeHead(200, { "X-Direct": "yes", "bad name": "invalid" }),
    { code: "ERR_INVALID_HTTP_TOKEN" });
  assert.strictEqual(res.headersSent, false);
  checkCache(res, stored(mode), expected(mode, true));
  res.writeHead(200, { "X-Retry": "ok" });
  const retryHeaders = stored(mode) ? { ...expected(mode, true), "x-retry": "ok" } : { "x-retry": "ok" };
  checkCache(res, stored(mode), retryHeaders);
}

const nested = new http.ServerResponse({ method: "GET" });
nested.writeHead(200, [["X-Mixed", "one"], ["x-MIXED", "two"]]);
checkCache(nested, false, { "x-mixed": ["one", "two"] });

const server = http.createServer((req, res) => {
  const mode = req.url.slice(1);
  prepare(res, mode);
  if (mode === "direct-object" || mode === "direct-array") {
    const fields = mode === "direct-object"
      ? { "X-Mixed": "one", "X-Between": "middle", "x-MIXED": "two" }
      : ["X-Mixed", "one", "X-Between", "middle", "x-MIXED", "two"];
    res.writeHead(200, fields);
    checkCache(res, false, { "x-mixed": ["one", "two"], "x-between": "middle" });
    res.end("body");
    return;
  }
  if (mode === "implicit") {
    res.setHeader("X-Before", "before");
    res.end("body");
    checkCache(res, true, { "x-before": "before" });
    return;
  }
  const fields = ["X-Direct", "yes", "Set-Cookie", "one=1", "Set-Cookie", "two=2"];
  res.writeHead(201, "Custom", fields);
  const headers = { ...expected(mode, true), "set-cookie": ["one=1", "two=2"] };
  checkCache(res, stored(mode), headers);
  res.end("body");
  checkCache(res, stored(mode), headers);
});

await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
try {
  for (const mode of [...modes, "implicit", "direct-object", "direct-array"]) {
    const result = await new Promise((resolve, reject) => {
      const req = http.get({ host: "127.0.0.1", port: server.address().port, path: "/" + mode }, res => {
        const chunks = [];
        res.on("data", chunk => chunks.push(chunk));
        res.on("error", reject);
        res.on("end", () => resolve({ headers: res.headers, status: res.statusCode,
          reason: res.statusMessage, body: Buffer.concat(chunks).toString() }));
      });
      req.on("error", reject);
    });
    assert.strictEqual(result.body, "body");
    if (mode === "direct-object" || mode === "direct-array") {
      assert.strictEqual(result.status, 200);
      assert.strictEqual(result.headers["x-mixed"], "one, two");
      assert.strictEqual(result.headers["x-between"], "middle");
    } else if (mode === "implicit") {
      assert.strictEqual(result.status, 200);
      assert.strictEqual(result.headers["x-before"], "before");
    } else {
      assert.strictEqual(result.status, 201);
      assert.strictEqual(result.reason, "Custom");
      assert.strictEqual(result.headers["x-direct"], "yes");
      assert.deepStrictEqual(result.headers["set-cookie"], ["one=1", "two=2"]);
      assert.strictEqual(result.headers["x-before"], expected(mode, false)["x-before"]);
    }
  }
} finally {
  server.close();
}
