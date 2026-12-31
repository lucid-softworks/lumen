import assert from "node:assert/strict";
import { tracingChannel } from "node:diagnostics_channel";

const trace = tracingChannel("trace-promise-lifecycle");
const events = [];
const result = { value: 42 };
const failure = new Error("expected failure");
const context = {};

for (const event of ["start", "end", "asyncStart", "asyncEnd", "error"]) {
  trace[event].subscribe((state) => {
    events.push([event, state.result, state.error, state === context]);
  });
}

let resolve;
const pending = new Promise((done) => { resolve = done; });
const resolved = trace.tracePromise(() => pending, context);
assert.deepEqual(events, [
  ["start", undefined, undefined, true],
  ["end", undefined, undefined, true],
]);
resolve(result);
assert.equal(await resolved, result);
assert.deepEqual(events.slice(2), [
  ["asyncStart", result, undefined, true],
  ["asyncEnd", result, undefined, true],
]);

events.length = 0;
delete context.result;
const rejected = trace.tracePromise(() => Promise.reject(failure), context);
await assert.rejects(rejected, (error) => error === failure);
assert.deepEqual(events, [
  ["start", undefined, undefined, true],
  ["end", undefined, undefined, true],
  ["error", undefined, failure, true],
  ["asyncStart", undefined, failure, true],
  ["asyncEnd", undefined, failure, true],
]);

events.length = 0;
delete context.error;
assert.throws(() => trace.tracePromise(() => { throw failure; }, context),
  (error) => error === failure);
assert.deepEqual(events, [
  ["start", undefined, undefined, true],
  ["error", undefined, failure, true],
  ["end", undefined, failure, true],
]);
