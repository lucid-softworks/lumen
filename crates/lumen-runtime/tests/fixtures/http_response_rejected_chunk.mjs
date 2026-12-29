// A chunk that write() or end() rejects leaves the head open, as in Node: setHeader() still
// works, and the next end() sends the header. A chunk rejected because the head is invalid must
// not reach the body either, even when the handler recovers and ends the response.
import assert from "node:assert";
import http from "node:http";

let failure;
const server = http.createServer((req, res) => {
  try {
    if (req.url.startsWith("/recover/")) {
      res.statusCode = 42;
      const call = req.url === "/recover/end" ? (r) => r.end("discard") : (r) => r.write("discard");
      assert.throws(() => call(res), { code: "ERR_HTTP_INVALID_STATUS_CODE" }, req.url);
      assert.equal(res.headersSent, false, req.url);
      res.statusCode = 200;
      res.end("ok");
      return;
    }
    const call = req.url === "/end" ? (r) => r.end({}) : (r) => r.write({});
    assert.throws(() => call(res), { code: "ERR_INVALID_ARG_TYPE" }, req.url);
    assert.equal(res.headersSent, false, req.url);
    res.setHeader("X-Test", "retry");
    res.end("ok");
  } catch (error) {
    failure = error;
    res.statusCode = 500;
    res.end();
  }
});

await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
try {
  const cases = [
    ["/write", { status: 200, header: "retry", data: "ok" }],
    ["/end", { status: 200, header: "retry", data: "ok" }],
    ["/recover/write", { status: 200, header: undefined, data: "ok" }],
    ["/recover/end", { status: 200, header: undefined, data: "ok" }],
  ];
  for (const [path, expected] of cases) {
    const reply = await new Promise((resolve, reject) => {
      const req = http.get({ host: "127.0.0.1", port: server.address().port, path, agent: false }, (res) => {
        let data = "";
        res.on("data", (chunk) => (data += chunk));
        res.on("end", () => resolve({ status: res.statusCode, header: res.headers["x-test"], data }));
      });
      req.on("error", reject);
    });
    assert.deepStrictEqual(reply, expected, path);
  }
  if (failure) throw failure;
} finally {
  server.close();
}
console.log("ok");
