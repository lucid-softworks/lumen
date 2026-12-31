import assert from "node:assert/strict";

const url = "http://localhost/";
const request = new Request(url, { method: "POST", duplex: "half", body: "hello" });
assert.equal(request.duplex, "half");
assert.equal(request.clone().duplex, "half");
assert.equal(new Request(request).duplex, "half");
assert.equal(new Request(url).duplex, "half");

const descriptor = Object.getOwnPropertyDescriptor(Request.prototype, "duplex");
assert.equal(descriptor.set, undefined);
assert.equal(descriptor.enumerable, true);
assert.equal(descriptor.configurable, true);
assert.throws(() => descriptor.get.call({}), TypeError);
