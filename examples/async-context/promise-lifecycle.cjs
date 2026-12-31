"use strict";

const assert = require("node:assert/strict");
const { promiseHooks } = require("node:v8");

const identity = Symbol("example-promise-id");
const events = [];
let nextId = 0;
let settled = 0;

// Hook callbacks stay synchronous and only append data. Printing or awaiting inside a hook
// can create more asynchronous work and make the trace recurse into itself.
const stop = promiseHooks.createHook({
  init(promise, parent) {
    promise[identity] = ++nextId;
    events.push({ event: "init", promise: promise[identity], parent: parent?.[identity] });
  },
  before(promise) { events.push({ event: "before", promise: promise[identity] }); },
  after(promise) { events.push({ event: "after", promise: promise[identity] }); },
});
const stopSettled = promiseHooks.onSettled(promise => {
  settled++;
  events.push({ event: "settled", promise: promise[identity] });
});

async function* values() {
  yield await Promise.resolve("first");
  try {
    await Promise.reject(new Error("Expected rejection"));
  } catch {
    yield "recovered";
  }
}

async function main() {
  const collected = [];
  const assimilated = Promise.resolve({
    then(resolve) { queueMicrotask(() => resolve("thenable")); },
  });
  await Promise.all([
    assimilated.then(value => { collected.push(value); }),
    (async () => {
      for await (const value of values()) collected.push(value);
    })(),
  ]);
  assert.deepEqual(collected.slice().sort(), ["first", "recovered", "thenable"]);

  // Wait until the surrounding reaction's after event has run before stopping observation.
  setImmediate(() => {
    stop();
    stopSettled();
    console.log(JSON.stringify({ collected, settled, events }, null, 2));
  });
}

main().catch(error => {
  stop();
  stopSettled();
  console.error(error);
  process.exitCode = 1;
});
