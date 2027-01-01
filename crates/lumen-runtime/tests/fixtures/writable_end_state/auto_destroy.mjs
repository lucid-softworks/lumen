import assert from "node:assert/strict";
import { Writable, Duplex, PassThrough, finished } from "node:stream";

const turn = () => new Promise(resolve => setImmediate(resolve));
const flags = s => [s.writable, s.writableEnded, s.writableFinished, s.destroyed, s.closed, s.errored];
const done = [false, true, true, false, false, null];
const closed = [false, true, true, true, true, null];

for (const options of [{}, { emitClose: false }, { autoDestroy: false }]) {
  const events = [];
  const s = new Writable(options);
  s.on("finish", () => events.push(["finish", ...flags(s)]));
  s.on("close", () => events.push(["close", ...flags(s)]));
  finished(s, () => events.push(["finished", ...flags(s)]));
  s.end(error => events.push(["callback", error, ...flags(s)]));
  assert.deepEqual(flags(s), [false, true, false, false, false, null]);
  await turn();
  const expected = [["callback", null, ...done], ["finish", ...done]];
  const emitsClose = options.autoDestroy !== false && options.emitClose !== false;
  if (emitsClose) expected.push(["close", ...closed]);
  expected.push(["finished", ...(emitsClose ? closed : done)]);
  assert.deepEqual(events, expected);
  assert.deepEqual(flags(s), options.autoDestroy === false ? done : closed);
  assert.throws(() => s.write(null), { code: "ERR_STREAM_NULL_VALUES" });
  s.destroy();
  s.destroy();
  await turn();
  assert.equal(events.filter(e => e[0] === "close").length, options.emitClose === false ? 0 : 1);
}

// Whichever side completes last must deliver its event before destruction.
for (const readableFirst of [false, true]) {
  const s = new Duplex({ read() {} });
  const events = [];
  for (const name of ["end", "finish", "close"]) s.on(name, () => events.push([name, s.destroyed]));
  s.resume();
  const end = () => s.push(null);
  const finish = () => s.end();
  (readableFirst ? end : finish)();
  await turn();
  assert.equal(s.destroyed, false);
  (readableFirst ? finish : end)();
  await turn();
  assert.deepEqual(events, [[readableFirst ? "end" : "finish", false],
    [readableFirst ? "finish" : "end", false], ["close", true]]);
  assert.deepEqual(flags(s), closed);
}

for (const options of [{ readable: false }, { writable: false }]) {
  const s = new Duplex(options);
  if (s.writable) s.end();
  else { s.push(null); s.resume(); }
  await turn();
  assert.deepEqual(flags(s), closed);
}

for (const chunk of [undefined, "buffered"]) {
  const s = new PassThrough();
  s.end(chunk);
  await turn();
  assert.deepEqual(flags(s), done);
  assert.equal(s.read()?.toString(), chunk);
  await turn();
  assert.deepEqual(flags(s), closed);
}

// An earlier empty read must not consume a future EOF. A paused reader
// can still consume it explicitly, or from its readable listener.
for (const mode of ["idle", "paused", "readable"]) {
  const s = new PassThrough();
  if (mode === "paused") s.pause();
  if (mode === "readable") s.on("readable", () => s.read());
  else s.read(0);
  s.end();
  await turn();
  if (mode !== "readable") {
    assert.deepEqual(flags(s), done);
    assert.equal(s.read(1), null);
    await turn();
  }
  assert.deepEqual(flags(s), closed);
}

for (const method of ["on", "once"]) {
  const s = new PassThrough();
  s.end();
  await turn();
  s[method]("readable", () => s.read());
  await turn();
  assert.deepEqual(flags(s), closed);
}

for (const size of [1, "1"]) {
  const s = new PassThrough();
  s.end("x");
  await turn();
  assert.equal(s.read(size).toString(), "x");
  await turn();
  assert.equal(s.destroyed, false);
  assert.equal(s.read(1), null);
  await turn();
  assert.deepEqual(flags(s), closed);
}

// A pending destroy hook owns closure, including any error reported to finished().
{
  const events = [];
  let release;
  const s = new Writable({ destroy(error, cb) {
    events.push(["destroy", error, this === s, s.destroyed, s.closed]);
    release = cb;
  } });
  s.on("finish", () => events.push("finish"));
  s.on("close", () => events.push("close"));
  let result;
  finished(s, error => { result = error; });
  s.on("error", error => events.push(error.message));
  s.end();
  await turn();
  s.destroy();
  assert.deepEqual(events, ["finish", ["destroy", null, true, true, false]]);
  const failure = new Error("cleanup failed");
  release(failure);
  release();
  await turn();
  assert.equal(s.errored, failure);
  assert.equal(s.closed, true);
  assert.deepEqual(events, ["finish", ["destroy", null, true, true, false], "cleanup failed", "close"]);
  assert.equal(result, failure);
}

// Explicit destruction reports a hook failure once, even with close suppressed.
{
  const events = [];
  const reason = new Error("stop");
  const failure = new Error("cleanup");
  class Sink extends Writable {
    _destroy(error, cb) { events.push(error); throw failure; }
  }
  const s = new Sink({ emitClose: false });
  s.on("error", error => events.push(error));
  s.on("close", () => events.push("close"));
  s.destroy(reason);
  s.destroy();
  assert.equal(s.errored, reason);
  assert.equal(s.closed, true);
  await turn();
  assert.deepEqual(events, [reason, failure]);
}

globalThis.passed = true;
