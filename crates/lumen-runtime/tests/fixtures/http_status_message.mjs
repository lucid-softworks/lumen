import assert from "node:assert/strict";
import { createServer } from "node:http";

const observed = [];
const server = createServer((req, res) => {
  const initial = res.statusMessage;
  if (req.url === "/custom") res.writeHead(299, "My status", { "x-reason": "custom" });
  if (req.url === "/flush") { res.statusCode = 201; res.flushHeaders(); }
  if (req.url === "/property") { res.statusMessage = "Assigned"; res.writeHead(202, {}); }
  if (req.url === "/unknown") res.writeHead(599);
  const sent = res.headersSent ? res.statusMessage : undefined;
  res.on("finish", () => observed.push([initial, sent, res.statusMessage]));
  res.end("done");
});
await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
try {
  for (const [path, expected] of [
    ["/implicit", "OK"], ["/custom", "My status"], ["/flush", "Created"],
    ["/property", "Assigned"], ["/unknown", "unknown"],
  ]) {
    const response = await fetch("http://127.0.0.1:" + server.address().port + path);
    assert.equal(await response.text(), "done");
    assert.equal(response.statusText, expected);
    assert.deepEqual(observed.shift(), [undefined, path === "/implicit" ? undefined : expected, expected]);
  }
} finally {
  await new Promise(resolve => server.close(resolve));
}
