import assert from "node:assert/strict";
import { ChildProcess } from "node:child_process";
import dgram from "node:dgram";
import { EventEmitter, once } from "node:events";
import fs from "node:fs";
import readline from "node:readline";
import { Duplex, PassThrough, Readable, Transform, Writable } from "node:stream";
import tls from "node:tls";
import tty from "node:tty";
import { inherits } from "node:util";
import zlib from "node:zlib";

// Any readable file will do. Nothing writes to it.
const file = process.execPath;

function legacyOf(Base) {
  function Legacy(...args) { Base.apply(this, args); this.ready = true; }
  inherits(Legacy, Base);
  return Legacy;
}

const codecs = [
  "Gzip", "Gunzip", "Deflate", "Inflate", "DeflateRaw", "InflateRaw", "Unzip",
  "BrotliCompress", "BrotliDecompress",
];

// [name, constructor, arguments, parent, makes a new object without `new`]
const cases = [
  ["TLSSocket", tls.TLSSocket, () => [], Duplex, false],
  ["Server", tls.Server, () => [{}], EventEmitter, true],
  ["ReadStream", fs.ReadStream, () => [file, { flags: "r" }], Readable, true],
  ["WriteStream", fs.WriteStream, () => [file, { flags: "r" }], Writable, true],
  ["Socket", dgram.Socket, () => ["udp4"], EventEmitter, false],
  ["ReadStream", tty.ReadStream, () => [0], Readable, true],
  ["WriteStream", tty.WriteStream, () => [1], Writable, true],
  ["ChildProcess", ChildProcess, () => [], EventEmitter, false],
  ["Interface", readline.Interface, () => [{ input: new PassThrough() }], EventEmitter, true],
  ...codecs.map((name) => [name, zlib[name], () => [], Transform, true]),
];

for (const [name, Base, args, Parent, callable] of cases) {
  const Legacy = legacyOf(Base);
  const legacy = new Legacy(...args());
  assert.ok(legacy.ready && legacy instanceof Legacy && legacy instanceof Base, name);
  assert.ok(legacy instanceof Parent, name);
  assert.ok(Object.hasOwn(legacy, "_events"), name);
  assert.equal(legacy.constructor, Legacy);

  // A legacy constructor can itself be the base of a class.
  class Child extends Legacy {}
  const child = new Child(...args());
  assert.ok(child instanceof Child && child.ready, name);

  // Classes and plain construction behave as before.
  class Modern extends Base {}
  const modern = new Modern(...args());
  assert.ok(modern instanceof Modern && modern instanceof Base, name);
  assert.equal(Object.getPrototypeOf(Modern), Base);
  assert.equal(new Base(...args()).constructor, Base);
  assert.equal(Base.name, name);
  assert.ok(!Object.keys(Base.prototype).includes("constructor"), name);

  if (callable) {
    assert.equal(Object.getPrototypeOf(Base(...args())), Base.prototype, name);
    assert.equal(Object.getPrototypeOf(Base.apply({}, args())), Base.prototype, name);
  } else {
    assert.throws(() => Base(...args()), TypeError, name);
  }
}

// A failed call without a receiver leaves the global object alone.
assert.equal(globalThis._events, undefined);
assert.equal(globalThis._id, undefined);

// Node's Zstd streams are classes, so both runtimes reject the old pattern.
for (const name of ["ZstdCompress", "ZstdDecompress"]) {
  const Base = zlib[name];
  if (!Base) continue;
  assert.equal(Base.name, name);
  assert.ok(new Base() instanceof Transform && new Base() instanceof Base);
  assert.throws(() => Base(), TypeError);
  assert.throws(() => new (legacyOf(Base))(), TypeError);
}

// TLS ticket keys belong to one server.
const LegacyServer = legacyOf(tls.Server);
const keys = Buffer.alloc(48, 7);
const first = new LegacyServer({ ticketKeys: keys });
const second = new LegacyServer({});
assert.deepEqual(first.getTicketKeys(), keys);
assert.equal(second.getTicketKeys().length, 48);
assert.notDeepEqual(second.getTicketKeys(), keys);
second.setTicketKeys(Buffer.alloc(48, 9));
assert.deepEqual(second.getTicketKeys(), Buffer.alloc(48, 9));
assert.deepEqual(first.getTicketKeys(), keys);
assert.throws(() => second.setTicketKeys("no"), TypeError);

// Arguments are still checked.
assert.throws(() => new (legacyOf(dgram.Socket))("udp5"), { code: "ERR_SOCKET_BAD_TYPE" });
const missing = new (legacyOf(fs.ReadStream))(file + ".missing");
const [error] = await once(missing, "error");
assert.equal(error.code, "ENOENT");

// Calling the constructor again keeps the listeners.
const emitter = new (legacyOf(dgram.Socket))("udp4");
let calls = 0;
emitter.on("ping", () => { calls += 1; });
dgram.Socket.call(emitter, "udp4");
emitter.emit("ping");
assert.equal(calls, 1);
