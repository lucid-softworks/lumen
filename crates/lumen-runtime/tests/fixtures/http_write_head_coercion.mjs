// Deliberate hardening: Node v24.24 coerces mutable objects twice; direct
// response fields must validate and send the same string instead.
import assert from "node:assert";
import http from "node:http";

function noCache(res, names) {
  assert.deepStrictEqual(res.getHeaderNames(), []);
  assert.deepStrictEqual(res.getRawHeaderNames(), []);
  assert.deepStrictEqual(Object.assign({}, res.getHeaders()), {});
  for (const name of names) {
    assert.strictEqual(res.getHeader(name), undefined);
    assert.strictEqual(res.hasHeader(name), false);
  }
}

for (const value of [undefined, [undefined]]) {
  const res = new http.ServerResponse({ method: "GET" });
  assert.throws(() => res.writeHead(200, {"X-Invalid": value}),
    { code: "ERR_HTTP_INVALID_HEADER_VALUE" });
  assert.strictEqual(res.headersSent, false);
  noCache(res, ["x-invalid"]);
}
for (const value of [Symbol("invalid"), [Symbol("invalid")],
  { toString() { return {}; }, valueOf() { return {}; } }]) {
  const res = new http.ServerResponse({ method: "GET" });
  assert.throws(() => res.writeHead(200, {"X-Invalid": value}), TypeError);
  assert.strictEqual(res.headersSent, false);
  noCache(res, ["x-invalid"]);
}
for (const array of [false, true]) {
  let conversions = 0;
  const invalid = { toString() { return ++conversions === 1 ? "bad\r\nheader" : "good"; } };
  const res = new http.ServerResponse({ method: "GET" });
  assert.throws(() => res.writeHead(200, {"X-Invalid": array ? [invalid] : invalid}),
    { code: "ERR_INVALID_CHAR" });
  assert.strictEqual(conversions, 1);
  assert.strictEqual(res.headersSent, false);
  noCache(res, ["x-invalid"]);
}

const server = http.createServer((req, res) => {
  const conversions = [0, 0, 0];
  const changing = (i, first) => ({
    toString() {
      return ++conversions[i] === 1 ? first : "bad\r\nsecond";
    },
  });
  const fields = [
    "X-Scalar", changing(0, "first"),
    "X-Array", [changing(1, "one"), changing(2, "two")],
  ];
  const headers = req.url === "/object" ? {"X-Scalar": fields[1], "X-Array": fields[3]}
    : req.url === "/flat" ? fields : [["X-Scalar", fields[1]], ["X-Array", fields[3]]];
  res.writeHead(200, headers);
  assert.deepStrictEqual(conversions, [1, 1, 1]);
  noCache(res, ["x-scalar", "x-array"]);
  res.end("body");
  assert.deepStrictEqual(conversions, [1, 1, 1]);
});
await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
try {
  for (const path of ["/object", "/flat", "/nested"]) {
    const result = await new Promise((resolve, reject) => {
      http.get({host: "127.0.0.1", port: server.address().port, path}, res => {
        const chunks = [];
        res.on("data", chunk => chunks.push(chunk));
        res.on("error", reject);
        res.on("end", () => resolve({ headers: res.headers, body: Buffer.concat(chunks).toString() }));
      }).on("error", reject);
    });
    assert.strictEqual(result.body, "body");
    assert.strictEqual(result.headers["x-scalar"], "first");
    assert.strictEqual(result.headers["x-array"], "one, two");
  }
} finally { server.close(); }
