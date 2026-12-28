const assert = require("node:assert/strict");
const http2 = require("node:http2");
const client = http2.connect("http://127.0.0.1:" + process.argv.at(-1));
const timer = setTimeout(() => { client.destroy(); throw Error("pipeline client timed out"); }, 5000);
client.on("error", error => { throw error; });
(async () => {
  const routes = ["/source-error", "/source-error-transform", "/response-error", "/raw-error",
    "/manual-response", "/manual-raw", "/raw-listener", "/response-plain", "/open-iterable",
    "/response-end", "/source-eof-reset", "/source-end-handler", "/source-end-later", "/prequeued", "/already-ended",
    "/normal", "/normal-transform", "/normal-iterable", "/pre-reset-eof", "/pre-reset-error-eof",
    "/pre-reset-open", "/setup-reset-eof", "/setup-reset-open", "/setup-source-error",
    "/ended-before-reset", "/setup-ended-reset", "/normal-generator", "/normal-generator-transform",
    "/generator-throw", "/generator-source-error", "/manual-before-after"];
  for (const route of routes) await new Promise(resolve => {
    const stream = client.request({":path": route});
    const hasError = (route.includes("error") && route !== "/setup-source-error") || route === "/generator-throw" || route.startsWith("/manual") || route === "/raw-listener";
    let body = "", error;
    stream.on("error", err => { error = err; });
    stream.on("data", chunk => { body += chunk; });
    stream.on("close", () => {
      assert.strictEqual(stream.rstCode, hasError ? 2 : 0);
      assert.strictEqual(error?.code, hasError ? "ERR_HTTP2_STREAM_ERROR" : undefined);
      assert.strictEqual(body, route.startsWith("/normal-generator") || route === "/generator-throw" ? "one" : route.startsWith("/normal") ? "body" : "");
      resolve();
    });
    stream.end();
  });
  clearTimeout(timer);
  console.log("http2 pipeline destruction: " + routes.length);
  client.close();
})();
