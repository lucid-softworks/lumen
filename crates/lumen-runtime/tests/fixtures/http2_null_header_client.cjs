const assert = require("node:assert/strict");
const http2 = require("node:http2");
const client = http2.connect("http://127.0.0.1:" + process.argv[1]);
const paths = ["/set", "/write"];
let done = 0;
setTimeout(() => { client.destroy(); process.exitCode = 1; }, 10000).unref();
for (const path of paths) {
  const request = client.request({":path": path});
  let headers, body = "";
  request.on("response", value => { headers = value; });
  request.on("data", chunk => { body += chunk; });
  request.on("end", () => {
    assert.strictEqual(headers[":status"], 203);
    assert.strictEqual(headers["x-existing"], "keep");
    assert.strictEqual(headers["x-number"], "42");
    assert.strictEqual(headers["x-empty"], "");
    assert.strictEqual(headers["x-array"], "null");
    assert.strictEqual(headers["x-retry"], "yes");
    assert.strictEqual(headers["x-invalid"], undefined);
    assert.strictEqual(headers["x-after"], undefined);
    assert.strictEqual(headers["x-first"], path === "/write" ? "before" : undefined);
    assert.strictEqual(body, "ok");
    if (++done === paths.length) {
      console.log("http2 null header guards:", done);
      client.close();
    }
  });
  request.end();
}
