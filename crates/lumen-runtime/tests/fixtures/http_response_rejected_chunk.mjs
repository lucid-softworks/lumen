// A rejected write leaves the head open and contributes no bytes to the retry.
import assert from "node:assert";
import http from "node:http";

const cases = {
  "/write": [200, (res) => res.write({}), "ERR_INVALID_ARG_TYPE"],
  "/end": [200, (res) => res.end({}), "ERR_INVALID_ARG_TYPE"],
  "/bad-both": [42, (res) => res.write({}), "ERR_INVALID_ARG_TYPE"],
  "/null": [42, (res) => res.write(null), "ERR_STREAM_NULL_VALUES"],
  "/recover/write": [42, (res) => res.write("discard"), "ERR_HTTP_INVALID_STATUS_CODE"],
  "/recover/end": [42, (res) => res.end("discard"), "ERR_HTTP_INVALID_STATUS_CODE"],
  "/status-empty": [42, (res) => res.end(), "ERR_HTTP_INVALID_STATUS_CODE"],
  "/status-head": [200, (res) => res.writeHead(42), "ERR_HTTP_INVALID_STATUS_CODE"],
};

let failure;
const server = http.createServer((req, res) => {
  try {
    const [status, call, code] = cases[req.url];
    res.statusCode = status;
    assert.throws(() => call(res), { code }, req.url);
    assert.equal(res.headersSent, false, req.url);
    res.statusCode = 200;
    if (!req.url.startsWith("/recover/")) res.setHeader("X-Test", "retry");
    res.end("ok");
  } catch (error) {
    failure = error;
    res.statusCode = 500;
    res.end();
  }
});

await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
try {
  for (const path of Object.keys(cases)) {
    const reply = await new Promise((resolve, reject) => {
      const req = http.get({ host: "127.0.0.1", port: server.address().port, path, agent: false }, (res) => {
        let data = "";
        res.on("data", (chunk) => (data += chunk));
        res.on("end", () => resolve({ status: res.statusCode, header: res.headers["x-test"], data }));
      });
      req.on("error", reject);
    });
    if (failure) throw failure;
    const header = path.startsWith("/recover/") ? undefined : "retry";
    assert.deepStrictEqual(reply, { status: 200, header, data: "ok" }, path);
  }
} finally {
  server.close();
}
console.log("ok");
