const { createHook, AsyncLocalStorage, executionAsyncId } = require("node:async_hooks");
const store = new AsyncLocalStorage();
const events = [];
function make(label) {
  return createHook({
    before(id) { events.push([id, label + ":before", store.getStore()]); },
    after(id) { events.push([id, label + ":after", store.getStore()]); }
  });
}
const first = make("first").enable(), second = make("second");
let reaction, continuation;
store.run("inside", () => Promise.resolve().then(async () => {
  reaction = executionAsyncId();
  first.disable();
  second.enable();
  await Promise.resolve();
  continuation = executionAsyncId();
  second.disable();
  first.enable();
}));
setImmediate(() => {
  first.disable();
  const assert = require("node:assert/strict");
  assert.notEqual(reaction, continuation);
  assert.equal(store.getStore(), undefined);
  // Adopting the async callback's return value can reuse the reaction ID.
  // Keep the first pair and check that all later notifications balance.
  function phases(target) {
    const calls = events.filter(([id]) => id === target);
    assert.ok(calls.length >= 2);
    assert.equal(calls.length % 2, 0);
    calls.forEach(([, phase, value], index) => {
      assert.equal(value, "inside");
      assert.ok(phase.endsWith(index % 2 ? ":after" : ":before"));
    });
    return calls.slice(0, 2).map(([, phase]) => phase);
  }
  assert.deepEqual(phases(reaction), ["first:before", "second:after"]);
  assert.deepEqual(phases(continuation), ["second:before", "first:after"]);
  console.log("restored");
});
