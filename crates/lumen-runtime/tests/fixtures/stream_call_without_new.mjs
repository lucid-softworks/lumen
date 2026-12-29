import assert from "node:assert/strict";
import { once } from "node:events";
import { inherits } from "node:util";
import Stream, { Readable, Writable, Duplex, Transform, PassThrough } from "node:stream";

const constructors = { Stream, Readable, Writable, Duplex, Transform, PassThrough };
const parents = { Readable: Stream, Writable: Stream, Duplex: Readable, Transform: Duplex, PassThrough: Transform };

for (const [name, Base] of Object.entries(constructors)) {
  // The pattern packages used before classes.
  function Legacy(options) { Base.call(this, options); this.ready = true; }
  inherits(Legacy, Base);
  const legacy = new Legacy({});
  assert.ok(legacy.ready && legacy instanceof Legacy && legacy instanceof Base && legacy instanceof Stream, name);
  assert.equal(legacy.constructor, Legacy);

  // A legacy constructor can itself be the base of a class.
  class Child extends Legacy {}
  assert.ok(new Child({}) instanceof Child && new Child({}).ready, name);

  // Classes and plain construction behave as before.
  class Modern extends Base {}
  assert.ok(new Modern() instanceof Modern && new Modern() instanceof Base, name);
  assert.equal(Object.getPrototypeOf(Modern), Base);
  assert.equal(new Base().constructor, Base);

  assert.deepEqual([Base.name, Base.length], [name, 1]);
  const { value, ...flags } = Object.getOwnPropertyDescriptor(Base.prototype, "constructor");
  assert.equal(value, Base);
  assert.deepEqual(flags, { writable: true, enumerable: false, configurable: true });
  const prototype = Object.getOwnPropertyDescriptor(Base, "prototype");
  assert.deepEqual([prototype.writable, prototype.enumerable, prototype.configurable], [true, false, false]);
  if (parents[name]) {
    assert.equal(Object.getPrototypeOf(Base), parents[name]);
    assert.equal(Object.getPrototypeOf(Base.prototype), parents[name].prototype);
    // Without a matching receiver the call makes a new stream.
    assert.equal(Object.getPrototypeOf(Base()), Base.prototype);
    assert.equal(Object.getPrototypeOf(Base.call({}, {})), Base.prototype);
  } else {
    assert.throws(() => Base(), TypeError);
  }
}

// Options reach the constructor, and the streams move data.
function Upper() { Transform.call(this, { highWaterMark: 7 }); }
inherits(Upper, Transform);
Upper.prototype._transform = function (chunk, encoding, callback) {
  callback(null, String(chunk).toUpperCase());
};
function Source(parts) { Readable.call(this, { objectMode: true }); this.parts = parts; }
inherits(Source, Readable);
Source.prototype._read = function () {};
function Sink() { Writable.call(this); this.text = ""; }
inherits(Sink, Writable);
Sink.prototype._write = function (chunk, encoding, callback) { this.text += chunk; callback(); };

const source = new Source(["one", "two"]);
const upper = new Upper();
const sink = new Sink();
assert.equal(source.readableObjectMode, true);
assert.equal(upper.readableHighWaterMark, 7);
assert.equal(upper.writableHighWaterMark, 7);
source.pipe(upper).pipe(sink);
for (const part of source.parts) source.push(part);
source.push(null);
await once(sink, "finish");
assert.equal(sink.text, "ONETWO");
