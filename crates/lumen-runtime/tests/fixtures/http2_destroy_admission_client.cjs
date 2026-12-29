const assert = require("node:assert/strict");
const http2 = require("node:http2");
const port = Number(process.argv.at(-1));
const client = http2.connect("http://127.0.0.1:" + port);
const timer = setTimeout(() => { client.destroy(); throw Error("admission client timed out"); }, 5000);
client.on("error", error => { throw error; });

(async () => {
  const routes = ["/raw-first", "/compat-first", "/raw-first-cork", "/compat-first-cork",
    "/raw-second-cork", "/compat-second-cork", "/raw-error", "/compat-error", "/compat-error-corked-end", "/error-later",
    "/signal", "/signal-custom", "/remote", "/remote-reentrant",
    "/raw-later", "/compat-later", "/raw-later-cork", "/compat-later-cork",
    "/raw-later-pending", "/compat-later-pending"];
  for (const route of routes) await new Promise(resolve => {
    const remote = route.startsWith("/remote");
    const signal = route.startsWith("/signal");
    const errorReset = route.includes("error");
    const stream = client.request({":path": route, ":method": remote ? "POST" : "GET"});
    let body = "", error;
    stream.setEncoding("utf8");
    stream.on("response", headers => {
      assert.strictEqual(headers[":status"], 200);
      if (remote) stream.close(8);
    });
    stream.on("data", chunk => { body += chunk; });
    stream.on("error", err => { error = err; });
    stream.on("close", () => {
      assert.strictEqual(stream.rstCode, remote || signal ? 8 : errorReset ? 2 : 0);
      assert.strictEqual(error?.code, errorReset ? "ERR_HTTP2_STREAM_ERROR" : undefined);
      if (route === "/compat-error-corked-end") assert.strictEqual(body, "abc");
      else assert.strictEqual(body, remote || signal || route.includes("first-cork") ? "" : (route === "/raw-later" || route === "/compat-later" || route.endsWith("-later-pending")) ? "ab" : "a");
      resolve();
    });
    if (remote) stream.write("upload");
    else stream.end();
  });
  clearTimeout(timer);
  console.log("http2 destroy admissions: " + routes.length);
  client.close();
})();
