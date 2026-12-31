import assert from "node:assert/strict";
import { Duplex, Writable } from "node:stream";

const turn = () => new Promise(resolve => setTimeout(resolve, 20));
const done = (chunk, encoding, callback) => callback();

for (const stream of [new Writable({ write: done }), new Duplex({ read() {}, write: done })]) {
  const events = [];
  const callback = name => error => events.push([name, error, stream.writableFinished]);
  stream.on("finish", () => events.push("finish"));
  stream.end("data", callback("first"));
  stream.end(callback("second"));
  stream.end(callback("third"));
  assert.deepEqual(events, []);
  await turn();
  assert.deepEqual(events.splice(0), [
    ["first", null, true], ["second", null, true], ["third", null, true], "finish",
  ]);
  stream.end(error => events.push(error.code));
  assert.deepEqual(events, []);
  await turn();
  assert.deepEqual(events, ["ERR_STREAM_ALREADY_FINISHED"]);
}

// Only the repeated call has a callback.
{
  const events = [];
  const stream = new Writable({ write: done, final: callback => setTimeout(callback, 1) });
  stream.on("finish", () => events.push("finish"));
  stream.end();
  stream.end(() => {
    events.push("second");
    stream.end(error => events.push(error.code));
  });
  await turn();
  assert.deepEqual(events, ["second", "finish", "ERR_STREAM_ALREADY_FINISHED"]);
}

globalThis.passed = true;
