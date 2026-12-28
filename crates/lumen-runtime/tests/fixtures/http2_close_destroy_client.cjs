const assert = require("node:assert/strict");
const http2 = require("node:http2");
const client = http2.connect("http://127.0.0.1:" + process.argv.at(-1));
const timer = setTimeout(() => { client.destroy(); throw Error("close/destroy client timed out"); }, 5000);
client.on("error", error => { throw error; });
(async () => {
  const routes = ["/close", "/close-raw", "/close-later", "/end", "/end-error", "/no-end"];
  for (const route of routes) await new Promise(resolve => {
    const stream = client.request({":path": route});
    let body = "", status, error;
    stream.on("response", headers => { status = headers[":status"]; });
    stream.on("data", chunk => { body += chunk; });
    stream.on("error", err => { error = err; });
    stream.on("close", () => {
      assert.strictEqual(status, route.startsWith("/close") ? undefined : 200);
      assert.strictEqual(body, "");
      // Node's client treats already-ended HEADERS as successful even when
      // raw server destruction reports a subsequent error reset.
      if (route !== "/end-error") {
        assert.strictEqual(stream.rstCode, 0);
        assert.strictEqual(error, undefined);
      } else assert.ok(stream.rstCode === 0 || stream.rstCode === 2);
      resolve();
    });
    stream.end();
  });
  clearTimeout(timer);
  console.log("http2 close/destroy: " + routes.length);
  client.close();
})();
