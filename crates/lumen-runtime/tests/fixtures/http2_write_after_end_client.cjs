const assert = require("node:assert/strict");
const http2 = require("node:http2");
const client = http2.connect("http://127.0.0.1:" + process.argv.at(-1));
const timer = setTimeout(() => { client.destroy(); throw Error("write after end client timed out"); }, 10000);
client.on("error", error => { throw error; });
(async () => {
  const routes = ["/null", "/undefined", "/number", "/object", "/array-buffer", "/string", "/no-listener"];
  for (const route of routes) await new Promise(resolve => {
    const stream = client.request({ ":path": route });
    let body = "";
    let status;
    stream.on("response", headers => { status = headers[":status"]; });
    stream.on("data", chunk => { body += chunk; });
    stream.on("error", () => {});
    stream.on("close", () => {
      assert.strictEqual(status, 200);
      assert.strictEqual(body, "ok");
      assert.strictEqual(stream.rstCode, http2.constants.NGHTTP2_INTERNAL_ERROR);
      resolve();
    });
    stream.end();
  });
  clearTimeout(timer);
  console.log("http2 write after end: " + routes.length);
  client.close();
})();
