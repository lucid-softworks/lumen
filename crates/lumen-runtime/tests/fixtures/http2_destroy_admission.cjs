const assert = require("node:assert/strict");
const http2 = require("node:http2");
const {addAbortSignal} = require("node:stream");

const server = http2.createServer((req, res) => {
  const raw = res.stream;
  const route = req.url;
  const callbacks = [], aborts = [];
  let closeCount = 0, responseCloses = 0, errors = 0;
  const error = new Error("reset reason");
  const controller = new AbortController();
  const remote = route === "/remote" || route === "/remote-reentrant";
  const signal = route === "/signal" || route === "/signal-custom";
  const delayed = route === "/error-later";
  const crossLater = route.includes("-later-") || route.endsWith("-later");
  const pendingFirst = route.endsWith("-later-pending");
  const corkedEnd = route === "/compat-error-corked-end";
  const errorReset = corkedEnd || delayed || route === "/raw-error" || route === "/compat-error";
  const callback = name => reason => callbacks.push([name, reason]);
  req.on("aborted", () => {
    aborts.push(["request", raw.closed, raw.rstCode]);
    if (route === "/remote-reentrant") { res.destroy(); res.uncork(); }
  });
  raw.on("aborted", () => aborts.push(["raw", raw.closed, raw.rstCode]));
  raw.on("error", err => {
    errors++;
    if (signal) {
      assert.strictEqual(err.name, "AbortError");
      assert.strictEqual(err.code, "ABORT_ERR");
      assert.strictEqual(err.cause, controller.signal.reason);
    } else assert.strictEqual(err, error);
  });
  res.on("close", () => { responseCloses++; });
  raw.on("close", () => {
    closeCount++;
    setTimeout(() => {
      const code = remote || signal ? 8 : errorReset ? 2 : 0;
      assert.deepStrictEqual(aborts, corkedEnd ? [] : [["request", true, code], ["raw", true, code]]);
      assert.strictEqual(raw.rstCode, code);
      assert.strictEqual(raw.destroyed, true);
      assert.strictEqual(closeCount, 1);
      assert.strictEqual(responseCloses, 1);
      assert.strictEqual(errors, signal || errorReset ? 1 : 0);
      const names = crossLater && !delayed ? ["a", "b", "c"] : remote ? (route === "/remote-reentrant" ? ["a"] : [])
        : signal ? [] : errorReset ? delayed ? ["a"] : ["a", "b"] : ["a", "b", "c", "d"];
      assert.deepStrictEqual(callbacks.map(([name]) => name), names);
      for (const [name, reason] of callbacks) {
        if (errorReset && !delayed) assert.strictEqual(reason, error);
        else if (delayed || (!remote && !route.includes("first-cork") && name === "a") ||
            (crossLater && name === "b" && !route.endsWith("-cork")))
          assert.ifError(reason);
        else assert.strictEqual(reason?.code, "ERR_STREAM_DESTROYED");
      }
      console.log("admission", route);
    }, 20);
  });
  if (signal) {
    addAbortSignal(controller.signal, res);
    if (route === "/signal-custom") controller.abort(error);
    else controller.abort();
  } else if (remote) {
    if (route === "/remote-reentrant") { res.cork(); res.write("a", callback("a")); }
    req.on("data", () => {});
    // Confirm server has installed its listeners before the peer resets.
    res.flushHeaders();
  } else if (errorReset) {
    const output = route.startsWith("/compat-") ? res : raw;
    if (corkedEnd) output.cork();
    output.write("a", reason => {
      callback("a")(reason);
      if (delayed) raw.destroy(error);
    });
    if (!delayed) {
      output.write("b", callback("b"));
      if (corkedEnd) output.end("c");
      raw.destroy(error);
    }
  } else if (crossLater) {
    const first = route.startsWith("/raw") ? raw : res;
    const second = first === raw ? res : raw;
    first.write("a", reason => {
      callback("a")(reason);
      if (route.endsWith("-cork")) second.cork();
      if (pendingFirst) second.write("c", callback("c"));
      else {
        second.write("b", callback("b"));
        first.write("c", callback("c"));
      }
      raw.destroy();
    });
    if (pendingFirst) first.write("b", callback("b"));
  } else {
    const first = route.startsWith("/raw") ? raw : res;
    const second = first === raw ? res : raw;
    if (route.includes("first-cork")) first.cork();
    first.write("a", callback("a"));
    if (route.includes("second-cork")) second.cork();
    second.write("b", callback("b"));
    first.write("c", callback("c"));
    second.write("d", callback("d"));
    raw.destroy();
  }
});
server.on("session", session => session.on("close", () => server.close()));
server.listen(0, "127.0.0.1", () => console.log("port", server.address().port));
server.address()?.port;
