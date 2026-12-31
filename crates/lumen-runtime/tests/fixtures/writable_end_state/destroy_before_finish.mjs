import assert from "node:assert/strict";
import { Duplex, PassThrough, Writable } from "node:stream";

const turn = () => new Promise(resolve => setImmediate(resolve));
const state = stream => [
  stream.writable, stream.writableEnded, stream.writableFinished,
  stream.destroyed, stream.closed, stream.errored,
];
const make = [
  options => new Writable(options),
  options => new Duplex({ read() {}, ...options }),
  ({ write, ...options }) => new PassThrough({
    ...options,
    ...(write && { transform(chunk, encoding, callback) {
      write(chunk, encoding, error => callback(error, chunk));
    } }),
  }),
];
const destroyed = "ERR_STREAM_DESTROYED";
function listen(stream, events) {
  stream.on("finish", () => events.push("finish"));
  stream.on("error", error => events.push(error));
  let closed;
  const close = new Promise(resolve => { closed = resolve; });
  stream.on("close", () => { events.push("close"); closed(); });
  return close;
}
const record = (events, name) => error => events.push([name, error?.code ?? error ?? null]);

for (const create of make.slice(0, 2)) {
  // An end scheduled for the current turn cannot finish a destroyed stream.
  {
    const stream = create({});
    const events = [];
    const close = listen(stream, events);
    assert.deepEqual(state(stream), [true, false, false, false, false, null]);
    stream.end(record(events, "first"));
    stream.end(record(events, "second"));
    assert.deepEqual(state(stream), [false, true, false, false, false, null]);
    stream.destroy();
    stream.destroy();
    assert.deepEqual(state(stream), [false, true, false, true, true, null]);
    await close;
    await turn();
    assert.deepEqual(events, [["first", destroyed], ["second", destroyed], "close"]);
    assert.equal(stream.writableLength, 0);
  }
}

for (const create of make) {
  // A held finalizer cannot settle the end callbacks a second time after close.
  {
    const events = [];
    let release, started;
    const entered = new Promise(resolve => { started = resolve; });
    const stream = create({ final(callback) { release = callback; started(); } });
    const close = listen(stream, events);
    const reason = new Error("destroy while finalizing");
    stream.end(record(events, "first"));
    stream.end(record(events, "second"));
    await entered;
    stream.destroy(reason);
    await close;
    release();
    await turn();
    assert.deepEqual(events, [["first", reason], ["second", reason], reason, "close"]);
    assert.deepEqual(state(stream), [false, true, false, true, true, reason]);
  }
}

for (const create of make) {
  // Let the in-flight callback complete with its own result. Buffered writes and
  // both end callbacks fail afterward, and the next _write never starts.
  const events = [];
  let release, started;
  const entered = new Promise(resolve => { started = resolve; });
  const stream = create({
    highWaterMark: 1,
    write(chunk, _encoding, callback) {
      events.push(String(chunk));
      release = callback;
      started();
    },
  });
  const close = listen(stream, events);
  stream.on("drain", () => events.push("drain"));
  assert.equal(stream.write("one", record(events, "active")), false);
  stream.write("two", record(events, "queued"));
  stream.end(record(events, "first"));
  stream.end(record(events, "second"));
  await entered;
  stream.destroy();
  await close;
  assert.deepEqual(events, ["one", "close"]);
  assert.equal(stream.writableLength, 6);
  release();
  await turn();
  assert.deepEqual(events, [
    "one", "close", ["active", null], ["queued", destroyed],
    ["first", destroyed], ["second", destroyed],
  ]);
  assert.equal(stream.writableLength, 0);
  assert.deepEqual(state(stream), [false, true, false, true, true, null]);
  stream.end(record(events, "late"));
  await turn();
  assert.deepEqual(events.at(-1), ["late", destroyed]);
}

for (const destroyError of [undefined, new Error("destroy error")]) {
  const events = [];
  let release, started;
  const entered = new Promise(resolve => { started = resolve; });
  const stream = new Writable({ write(_chunk, _encoding, callback) {
    release = callback;
    started();
  } });
  const close = listen(stream, events);
  const writeError = new Error("late write failure");
  const terminalError = destroyError ?? writeError;
  stream.write("one", error => {
    assert.equal(stream.errored, terminalError);
    events.push(["active", error]);
  });
  stream.write("two", record(events, "queued"));
  stream.end(record(events, "end"));
  await entered;
  stream.destroy(destroyError);
  await close;
  release(writeError);
  await turn();
  assert.deepEqual(events, [
    ...(destroyError ? [destroyError] : []), "close",
    ["active", writeError], ["queued", terminalError], ["end", terminalError],
  ]);
}

{
  const events = [];
  let release, started;
  const entered = new Promise(resolve => { started = resolve; });
  const stream = new PassThrough({ flush(callback) { release = callback; started(); } });
  const close = listen(stream, events);
  stream.on("end", () => events.push("readable end"));
  stream.on("data", chunk => events.push(String(chunk)));
  stream.end(record(events, "end"));
  await entered;
  stream.destroy();
  await close;
  release(null, "late flush");
  await turn();
  assert.deepEqual(events, [["end", destroyed], "close"]);
}

{
  const stream = new Writable();
  const events = [];
  const close = listen(stream, events);
  stream.end(record(events, "end"));
  stream.write("late", record(events, "write"));
  await close;
  const code = "ERR_STREAM_WRITE_AFTER_END";
  assert.equal(events[0][0], "write");
  assert.equal(events[0][1], code);
  assert.deepEqual(events[1], ["end", code]);
  assert.equal(events[2].code, code);
  assert.equal(events[3], "close");
  assert.equal(stream.errored, events[2]);
  assert.equal(stream.destroyed, true);
}

globalThis.passed = true;
