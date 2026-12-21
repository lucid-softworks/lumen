import assert from "node:assert/strict";

const map = new Map([["city", "Da Nang"], ["count", 2]]);
assert.equal(new URLSearchParams(map).toString(), "city=Da+Nang&count=2");

function* pairs() {
  yield ["topic", "js"];
  yield new Set(["topic", "rust"]);
}
const params = new URLSearchParams(pairs());
assert.deepEqual(params.getAll("topic"), ["js", "rust"]);
assert.equal(params.toString(), "topic=js&topic=rust");

const clone = new URLSearchParams(params);
params.append("topic", "go");
assert.deepEqual(clone.getAll("topic"), ["js", "rust"]);
assert.equal(new URLSearchParams({ city: "Da Nang" }).get("city"), "Da Nang");
assert.equal(new URLSearchParams("?city=Da+Nang").get("city"), "Da Nang");

assert.throws(() => new URLSearchParams(new Set([["only-key"]])), TypeError);
assert.throws(() => new URLSearchParams(new Set([["key", "value", "extra"]])), TypeError);
assert.throws(() => new URLSearchParams([{ 0: "city", 1: "Da Nang", length: 2 }]), TypeError);
