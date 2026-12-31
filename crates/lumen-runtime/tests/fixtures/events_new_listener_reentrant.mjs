import assert from "node:assert/strict";
import { EventEmitter } from "node:events";

const oneShot = new EventEmitter();
const seen = [];
const ready = () => seen.push("ready");
oneShot.once("newListener", (type, listener) => {
  assert.equal(type, "ready");
  assert.equal(listener, ready);
  seen.push("newListener");
});
oneShot.on("ready", ready);
assert.deepEqual(oneShot.eventNames(), ["ready"]);
assert.equal(oneShot.emit("ready"), true);
assert.deepEqual(seen, ["newListener", "ready"]);

const replaced = new EventEmitter();
const order = [];
replaced.on("newListener", () => {
  replaced.removeAllListeners();
  replaced.on("ready", () => order.push("nested"));
});
replaced.prependListener("ready", () => order.push("prepended"));
assert.equal(replaced.listenerCount("ready"), 2);
assert.equal(replaced.emit("ready"), true);
assert.deepEqual(order, ["prepended", "nested"]);
