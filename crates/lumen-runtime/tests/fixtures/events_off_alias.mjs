import assert from "node:assert/strict";
import { EventEmitter } from "node:events";

assert.equal(EventEmitter.prototype.off, EventEmitter.prototype.removeListener);

class Stream extends EventEmitter {
  removeListener(type, listener) {
    return this.off(type, listener);
  }
}

const stream = new Stream();
const listener = () => {};
stream.on("data", listener);
assert.equal(stream.removeListener("data", listener), stream);
assert.equal(stream.listenerCount("data"), 0);
