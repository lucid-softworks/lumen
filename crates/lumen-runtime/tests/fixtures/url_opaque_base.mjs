import assert from "node:assert/strict";

for (const base of ["memo:", "memo:body", "data:,text?q=1#old"]) {
  for (const input of ["", "next", "../next", "/next", "?q=2", "//example.test"]) {
    assert.throws(() => new URL(input, base), TypeError, `${input} relative to ${base}`);
    assert.equal(URL.canParse(input, base), false);
    assert.equal(URL.parse(input, base), null);
  }
}
const opaque = "data:,text?q=1#old";
assert.equal(new URL("#new marker", opaque).href, "data:,text?q=1#new%20marker");
assert.equal(new URL("#", opaque).href, "data:,text?q=1#");
assert.equal(URL.parse("#present", "memo:").href, "memo:#present");
assert.equal(new URL("https://example.test/page", opaque).href, "https://example.test/page");

// Non-special hierarchical and explicitly empty authorities are not opaque.
assert.equal(new URL("next", "memo:/docs/index").href, "memo:/docs/next");
assert.equal(new URL("next", "memo://example.test").href, "memo://example.test/next");
assert.equal(new URL("next", "memo://").pathname, "/next");
