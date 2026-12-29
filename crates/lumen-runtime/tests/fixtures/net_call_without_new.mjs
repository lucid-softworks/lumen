import assert from "node:assert/strict";
import { EventEmitter, once } from "node:events";
import net, { Server, Socket } from "node:net";
import { Duplex } from "node:stream";
import { inherits } from "node:util";

function LegacyServer(options, listener) { Server.call(this, options, listener); this.ready = true; }
inherits(LegacyServer, Server);
function LegacySocket(options) { Socket.call(this, options); this.ready = true; }
inherits(LegacySocket, Socket);

for (const [Base, Legacy, parent, length] of [[Server, LegacyServer, EventEmitter, 2], [Socket, LegacySocket, Duplex, 1]]) {
  const legacy = new Legacy({ allowHalfOpen: true });
  assert.ok(legacy.ready && legacy.allowHalfOpen && legacy instanceof Legacy && legacy instanceof Base);
  class Child extends Legacy {}
  assert.ok(new Child() instanceof Child && new Child().ready);
  class Modern extends Base {}
  assert.ok(new Modern() instanceof Modern && new Modern() instanceof Base);
  assert.equal(Base.length, length);
  assert.equal(Object.getPrototypeOf(Base), parent);
  assert.equal(Object.getPrototypeOf(Base.prototype), parent.prototype);
  assert.equal(Base.prototype.constructor, Base);
  assert.ok(!Object.keys(Base.prototype).includes("constructor"));
  // Without a matching receiver the call makes a new object.
  assert.equal(Object.getPrototypeOf(Base()), Base.prototype);
}
assert.equal(net.Stream, Socket);

// Both legacy ends carry real traffic.
const server = new LegacyServer((socket) => socket.on("data", (data) => socket.end(`echo ${data}`)));
server.listen(0, "127.0.0.1");
await once(server, "listening");
const socket = new LegacySocket();
let reply = "";
socket.on("data", (data) => { reply += data; });
socket.connect(server.address().port, "127.0.0.1", () => socket.write("hello"));
await once(socket, "close");
assert.equal(reply, "echo hello");
server.close();
await once(server, "close");
