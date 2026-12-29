import assert from "node:assert/strict";
import { Duplex, Writable } from "node:stream";

const turn = () => new Promise(resolve => setTimeout(resolve, 20));
const done = (chunk, encoding, callback) => callback();
const make = [
  () => new Writable({ write: done }),
  () => new Duplex({ read() {}, write: done }),
];
function record(stream) {
  const events = [];
  stream.on("error", error => events.push(["error", error.code, error.message]));
  return [events, name => error => events.push([name, error.code, error.message])];
}
const failure = name => [name, "ERR_STREAM_WRITE_AFTER_END", "write after end"];

for (const create of make) {
  // With a callback Node calls it first and still emits 'error', once.
  {
    const stream = create();
    const [events, callback] = record(stream);
    stream.end();
    assert.equal(stream.write("a", callback("first")), false);
    assert.equal(stream.write("b", "utf8", callback("second")), false);
    stream.end("c", callback("end"));
    assert.deepEqual(events, []);
    await turn();
    assert.deepEqual(events, [failure("first"), failure("error"), failure("second"), failure("end")]);
  }
  // Without a callback the error is not thrown from inside write().
  {
    const stream = create();
    const [events] = record(stream);
    stream.end();
    assert.equal(stream.write("a"), false);
    assert.deepEqual(events, []);
    await turn();
    assert.deepEqual(events, [failure("error")]);
  }
  // end(chunk) after end() reports the write error to its own callback.
  {
    const stream = create();
    const [events, callback] = record(stream);
    stream.end();
    stream.end("a", "utf8", callback("end"));
    await turn();
    assert.deepEqual(events, [failure("error"), failure("end")]);
  }
  // A destroyed stream gets the callback error without a new 'error' event.
  {
    const stream = create();
    const [events, callback] = record(stream);
    stream.destroy();
    stream.end();
    stream.write("a", callback("write"));
    await turn();
    assert.deepEqual(events, [failure("write")]);
  }
}

// Node destroys a finished stream by itself, so a late write has no 'error' event
// unless autoDestroy is off or the readable side is still open.
for (const [create, emits] of [
  [() => new Writable({ write: done }), false],
  [() => new Writable({ write: done, autoDestroy: false }), true],
  [() => new Duplex({ read() {}, write: done }), true],
  [() => new Duplex({ read() {}, write: done }).resume().on("end", () => {}), false],
]) {
  const stream = create();
  const [events, callback] = record(stream);
  if (!emits && stream.push) stream.push(null);
  stream.end();
  await turn();
  stream.write("a", callback("late"));
  await turn();
  assert.deepEqual(events, emits ? [failure("late"), failure("error")] : [failure("late")]);
}

globalThis.passed = true;
