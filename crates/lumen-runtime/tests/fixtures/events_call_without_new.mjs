import assert from "node:assert/strict";
import { createRequire } from "node:module";
import { inherits } from "node:util";
import EventEmitter from "node:events";

// The pattern packages used before classes.
function Legacy(name) {
  EventEmitter.call(this);
  this.name = name;
}
inherits(Legacy, EventEmitter);
Legacy.prototype.greet = function () { return this.emit("greet", this.name); };

const first = new Legacy("first");
const second = new Legacy("second");
const seen = [];
first.on("greet", function (name) { seen.push(this === first, name); });
assert.equal(first.greet(), true);
assert.equal(second.greet(), false);
assert.deepEqual(seen, [true, "first"]);
assert.ok(first instanceof EventEmitter);
assert.equal(first.constructor, Legacy);

// Arguments reach the constructor, so options still work.
function Capturing() { EventEmitter.apply(this, arguments); }
Capturing.prototype = Object.create(EventEmitter.prototype);
const capturing = new Capturing({ captureRejections: true });
const rejected = new Promise((resolve) => capturing.on("error", resolve));
const reason = new Error("rejected");
capturing.on("work", async () => { throw reason; });
capturing.emit("work");
assert.equal(await rejected, reason);

// A legacy constructor can itself be the base of a class.
class Child extends Legacy {}
const child = new Child("child");
child.once("greet", (name) => seen.push(name));
child.greet();
assert.equal(seen.at(-1), "child");
assert.ok(child instanceof Child && child instanceof Legacy);

// Classes and plain construction behave as before.
class Modern extends EventEmitter {
  constructor() { super({ captureRejections: false }); this.ready = true; }
}
assert.ok(new Modern().ready && new Modern() instanceof EventEmitter);
assert.equal(Object.getPrototypeOf(Modern), EventEmitter);
assert.equal(new EventEmitter().constructor, EventEmitter);
assert.deepEqual([EventEmitter.name, EventEmitter.length], ["EventEmitter", 1]);
assert.equal(createRequire(import.meta.url)("events"), EventEmitter);

// Without a receiver there is nothing to initialize.
assert.throws(() => EventEmitter(), TypeError);
