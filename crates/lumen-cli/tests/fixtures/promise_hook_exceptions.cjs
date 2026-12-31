const { promiseHooks } = require("node:v8");
const assert = require("node:assert/strict");
const phase = process.argv[2];
const poison = process.argv[3] === "poison-push";
const originalPush = Array.prototype.push;
const events = [];
const record = (entry) => { events[events.length] = entry; };
const errors = [new Error("one"), new Error("two")];

process.on("uncaughtExceptionMonitor", (error, origin) => {
  assert.equal(origin, "uncaughtException");
  assert.ok(errors.includes(error));
  record("monitor:" + error.message);
});
process.on("uncaughtException", (error, origin) => {
  assert.equal(origin, "uncaughtException");
  assert.ok(errors.includes(error));
  record("caught:" + error.message);
});
process.on("unhandledRejection", () => {
  record("unexpected rejection");
});

queueMicrotask(() => record("microtask"));
for (const error of errors) {
  const stop = promiseHooks[phase](() => {
    record("hook:" + error.message);
    stop();
    if (poison && error === errors[0]) {
      Array.prototype.push = () => { throw new Error("modified Array.prototype.push"); };
    }
    throw error;
  });
}
record("before resolve");
Promise.resolve(42).then((value) => {
  record("reaction:" + value);
  queueMicrotask(() => record("reaction microtask"));
});
Array.prototype.push = originalPush;
record("after resolve");
setImmediate(() => console.log(events.join(",")));
