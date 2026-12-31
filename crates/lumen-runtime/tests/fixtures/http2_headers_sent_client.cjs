const assert = require("node:assert/strict");
const http2 = require("node:http2");
const paths = ["/head", "/write", "/end", "/flush", "/stream", "/cork", "/invalid"];
const client = http2.connect("http://127.0.0.1:" + process.argv[process.argv.length - 1]);
let completed = 0;
setTimeout(() => { client.destroy(); process.exitCode = 1; }, 10000).unref();
for (const path of paths) {
  const req = client.request({ ":path": path });
  let body = "";
  let response;
  req.on("response", headers => response = headers);
  req.on("data", chunk => body += chunk);
  req.on("end", () => {
    assert.strictEqual(response[":status"], path === "/head" ? 201 : path === "/stream" ? 202 : 200);
    assert.strictEqual(response["x-early"], path === "/stream" ? "wire" : "before");
    assert.strictEqual(response["x-late"], undefined);
    assert.strictEqual(response["x-removed"], undefined);
    assert.strictEqual(body, path === "/write" || path === "/cork" ? "partdone" : "done");
    if (++completed === paths.length) {
      console.log("http2 headers sent: " + completed);
      client.close();
    }
  });
  req.end();
}
