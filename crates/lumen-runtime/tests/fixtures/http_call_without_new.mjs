import assert from "node:assert/strict";
import { once } from "node:events";
import http from "node:http";
import net from "node:net";
import { inherits } from "node:util";

const { Agent, ClientRequest, IncomingMessage, OutgoingMessage, Server, ServerResponse } = http;

function legacyOf(Base) {
  function Legacy(...args) { Base.apply(this, args); this.ready = true; }
  inherits(Legacy, Base);
  return Legacy;
}

for (const Base of [Agent, Server, IncomingMessage, ServerResponse, OutgoingMessage]) {
  const Legacy = legacyOf(Base);
  const legacy = new Legacy({});
  assert.ok(legacy.ready && legacy instanceof Legacy && legacy instanceof Base, Base.name);
  class Child extends Legacy {}
  assert.ok(new Child({}) instanceof Child && new Child({}).ready, Base.name);
  class Modern extends Base {}
  assert.ok(new Modern({}) instanceof Modern && new Modern({}) instanceof Base, Base.name);
  assert.equal(Object.getPrototypeOf(Modern), Base);
  assert.equal(new Base({}).constructor, Base);
  assert.ok(!Object.keys(Base.prototype).includes("constructor"));
}
assert.equal(Object.getPrototypeOf(Server), net.Server);
assert.equal(Object.getPrototypeOf(ClientRequest), OutgoingMessage);

// Only these two make a new object when the receiver does not match.
assert.equal(Object.getPrototypeOf(Agent()), Agent.prototype);
assert.equal(Object.getPrototypeOf(Server()), Server.prototype);
for (const Base of [IncomingMessage, ServerResponse, OutgoingMessage]) assert.throws(() => Base(), TypeError);

// Legacy ends carry a real request. An agent made without new is a plain one.
const LegacyServer = legacyOf(Server);
const server = new LegacyServer((req, res) => res.end(`${req.method} ${req.url}`));
server.listen(0, "127.0.0.1");
await once(server, "listening");
const LegacyRequest = legacyOf(ClientRequest);
const request = new LegacyRequest({ host: "127.0.0.1", port: server.address().port, path: "/legacy", agent: Agent() });
assert.ok(request.ready && request instanceof ClientRequest);
request.end();
const [response] = await once(request, "response");
let body = "";
for await (const chunk of response) body += chunk;
assert.equal(body, "GET /legacy");
server.close();
await once(server, "close");
