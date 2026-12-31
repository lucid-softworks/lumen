import assert from "node:assert/strict";

let delivered;
const server = Bun.serve({
  hostname: "127.0.0.1",
  port: 0,
  async fetch(request, server) {
    delivered = request;
    await Promise.resolve();
    const peer = server.requestIP(request);
    assert.ok(peer, "active network request has a connected peer");
    assert.equal(peer.address, "127.0.0.1");
    assert.equal(peer.family, "IPv4");
    assert.ok(Number.isInteger(peer.port) && peer.port > 0 && peer.port <= 65535);
    assert.notEqual(peer.port, server.port);
    assert.equal(server.requestIP(request.clone()), null);
    peer.address = "changed";
    assert.equal(server.requestIP(request).address, "127.0.0.1");
    return new Response("ok");
  },
});
try {
  assert.equal(server.requestIP(new Request(server.url.href)), null);
  const response = await fetch(server.url.href, { headers: { "X-Forwarded-For": "192.0.2.1" } });
  assert.equal(await response.text(), "ok");
  assert.throws(() => server.requestIP(), TypeError);
  assert.throws(() => server.requestIP({}), TypeError);
} finally {
  await server.stop();
}
assert.equal(server.requestIP(delivered), null);
