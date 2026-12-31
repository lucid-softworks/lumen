import assert from "node:assert/strict";

assert.equal(new URLSearchParams().size, 0);
assert.equal(new URLSearchParams(undefined).size, 0);
for (const [init, key] of [
  [null, "null"],
  [false, "false"],
  [true, "true"],
  [-2.5, "-2.5"],
  [NaN, "NaN"],
  [Infinity, "Infinity"],
  [123n, "123"],
]) {
  const params = new URLSearchParams(init);
  assert.equal(params.size, 1, key);
  assert.equal(params.get(key), "");
  assert.equal(params.toString(), key + "=");
}
assert.throws(() => new URLSearchParams(Symbol("name")), TypeError);

// Record and sequence initializers are still handled as collections.
assert.equal(new URLSearchParams({first: 42}).toString(), "first=42");
assert.equal(new URLSearchParams([["a", "1"], ["a", "2"]]).toString(), "a=1&a=2");
