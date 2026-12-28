const assert = require("node:assert/strict");
const http2 = require("node:http2");
const port = Number(process.argv.at(-1));
const client = http2.connect("http://127.0.0.1:" + port);
const timeout = setTimeout(() => { client.destroy(); throw Error("HTTP/2 destroy client timed out"); }, 5000);
client.on("error", error => { throw error; });

function request(path) {
  return new Promise(resolve => {
    const stream = client.request({":path": path});
    let headers, data = "", error;
    stream.setEncoding("utf8");
    stream.on("response", h => { headers = h; });
    stream.on("data", chunk => { data += chunk; });
    stream.on("error", err => { error = err; });
    stream.on("close", () => {
      if (path === "/live") {
        assert.strictEqual(error, undefined);
        assert.strictEqual(headers[":status"], 201);
        assert.strictEqual(headers["x-live"], "yes");
        assert.strictEqual(data, "alive");
      } else if (path === "/raw-callback" || path === "/compat-callback") {
        assert.strictEqual(headers[":status"], 200);
        assert.strictEqual(data, "before");
        assert.strictEqual(stream.rstCode, 0);
        assert.strictEqual(error, undefined);
      } else if (path === "/pending-end") {
        // Node can dispatch the earlier end chunk before destruction, while
        // Lumen defers writable dispatch. Neither can send anything else.
        assert.ok(data === "" || data === "pending");
        assert.strictEqual(stream.rstCode, 0);
        assert.strictEqual(error, undefined);
      } else {
        assert.strictEqual(headers, undefined);
        assert.strictEqual(data, "");
        assert.strictEqual(stream.rstCode, path === "/error" ? 2 : 0);
        assert.strictEqual(error?.code, path === "/error" ? "ERR_HTTP2_STREAM_ERROR" : undefined);
      }
      resolve();
    });
    stream.end();
  });
}
(async () => {
  for (const path of ["/plain", "/error", "/queued", "/raw-callback", "/compat-callback", "/pending-end", "/live"]) await request(path);
  clearTimeout(timeout);
  console.log("http2 destroyed streams: 7");
  client.close();
})();
