const assert = require("node:assert/strict");
const { DatabaseSync } = require("node:sqlite");
const { registerHooks } = require("node:module");
const db = new DatabaseSync(":memory:");
const select = db.prepare("SELECT hex(?) AS h, length(?) AS n");
const scalar = "\u{10ffff}";
function check(config) {
  assert.equal(config.value, scalar);
  assert.equal(config.value.length, 2);
  assert.equal(config.value.codePointAt(0), 0x10ffff);
  assert.equal(config[scalar], "property");
  assert.equal(new URL(config.url).href, "http://e.com/%F4%8F%BF%BF");
  assert.equal(new Request(config.url).url, "http://e.com/%F4%8F%BF%BF");
  const row = select.get(config.value, config.value);
  assert.equal(row.h, "F48FBFBF");
  assert.equal(row.n, 1);
  assert.equal(config.escaped, scalar);
  assert.equal(config.lone, "\udfff");
  assert.equal(config.ordinary, "é");
}
check(require("./raw.json"));
const hooks = registerHooks({ load(url, context, next) { return next(url, context); } });
try {
  check(require("./hooked.json"));
} finally {
  hooks.deregister();
}
db.close();
// Keep the existing CJS read/parse error paths separate from normalization.
assert.throws(() => require("./malformed.json"), SyntaxError);
