const assert = require("node:assert/strict");
const http2 = require("node:http2");
const client = http2.connect("http://127.0.0.1:" + process.argv[process.argv.length - 1]);
setTimeout(() => { client.destroy(); process.exitCode = 1; }, 10000).unref();
const req = client.request();
let body = "";
req.on("response", headers => assert.strictEqual(headers[":status"], 200));
req.on("data", chunk => body += chunk);
req.on("end", () => {
  assert.strictEqual(body, "ok");
  console.log("raw HTTP2 validation: ok");
  client.close();
});
req.end();
