import assert from "node:assert/strict";
import { createServer } from "node:http";
import { createConnection } from "node:net";

const listen = server => new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
const close = server => new Promise(resolve => server.close(resolve));

// A running response must finish before graceful shutdown reports completion.
let entered, finish;
const started = new Promise(resolve => { entered = resolve; });
const order = [];
const active = createServer((req, res) => {
  res.on("finish", () => order.push("finish"));
  finish = () => res.end("done");
  entered();
});
await listen(active);
const reply = fetch("http://127.0.0.1:" + active.address().port, { headers: { connection: "close" } });
await started;
const drained = close(active).then(() => order.push("close"));
await new Promise(resolve => setTimeout(resolve, 15));
finish();
assert.equal(await (await reply).text(), "done");
await drained;
assert.deepEqual(order, ["finish", "close"]);

// An idle loopback connection sends no application data, ever.
const idle = createServer();
await listen(idle);
const client = createConnection(idle.address().port, "127.0.0.1");
const clientClosed = new Promise(resolve => client.once("close", resolve));
let expired = false;
const timeout = setTimeout(() => { expired = true; client.destroy(); }, 3000);
try {
  await new Promise(resolve => client.once("connect", resolve));
  await new Promise(resolve => setTimeout(resolve, 20));
  const stopped = close(idle);
  idle.closeAllConnections();
  await Promise.all([stopped, clientClosed]);
  assert.equal(expired, false, "force-close must release the idle socket, not the test deadline");
} finally {
  clearTimeout(timeout);
  client.destroy();
}

// Force-close is also allowed after graceful shutdown started. No application
// response is needed to release this connection.
let received;
const receivedRequest = new Promise(resolve => { received = resolve; });
const pending = createServer(() => received());
await listen(pending);
const interrupted = fetch("http://127.0.0.1:" + pending.address().port).then(() => false, () => true);
await receivedRequest;
const settled = close(pending);
pending.closeAllConnections();
assert.equal(await interrupted, true);
await settled;
