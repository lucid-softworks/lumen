const assert = require("node:assert/strict");
const { registerHooks } = require("node:module");
const { DatabaseSync } = require("node:sqlite");
const scalar = "\u{10ffff}";
const source = '{"value":"' + scalar + '","' + scalar + '":"property","escaped":"\\udbff\\udfff","lone":"\\udfff","ordinary":"é"}';
const db = new DatabaseSync(":memory:");
const select = db.prepare("SELECT hex(?) AS h, length(?) AS n");
function check(value) {
  assert.equal(value.value.length, 2);
  assert.equal(value.value.codePointAt(0), 0x10ffff);
  assert.equal(value.value, scalar);
  assert.equal(value[scalar], "property");
  assert.equal(value.escaped, scalar);
  assert.equal(value.lone, "\udfff");
  assert.equal(value.ordinary, "é");
  assert.equal(new Request("http://e.com/" + value.value).url, "http://e.com/%F4%8F%BF%BF");
  const row = select.get(value.value, value.value);
  assert.equal(row.h, "F48FBFBF");
  assert.equal(row.n, 1);
}
const hook = registerHooks({
  load(url, context, next) {
    const name = url.slice(url.lastIndexOf("/") + 1);
    const result = value => ({ format: "json", source: value, shortCircuit: true });
    if (name === "hook-string.json" || name === "hook-cjs-string.json") return result(source);
    if (name === "hook-bytes.json" || name === "hook-cjs-bytes.json") return result(new TextEncoder().encode(source));
    if (name === "hook-lone.json") return result('{"value":"\udfff"}');
    if (name === "hook-malformed.json") return result('{"value":');
    const loaded = next(url, context);
    if (name === "hook-default.json") {
      const text = typeof loaded.source === "string" ? loaded.source : new TextDecoder().decode(loaded.source);
      // The raw loader's source must be correct inside the JS hook, not just
      // after the result is returned to the engine.
      const parsed = JSON.parse(text);
      assert.equal(parsed.value, scalar);
      assert.equal(parsed[scalar], "property");
    }
    return loaded;
  }
});
(async () => {
  try {
    for (const name of ["hook-default.json", "hook-string.json", "hook-bytes.json"]) {
      check((await import("./" + name, { with: { type: "json" } })).default);
    }
    const lone = (await import("./hook-lone.json", { with: { type: "json" } })).default.value;
    assert.equal(lone, "\udfff");
    assert.equal(lone.length, 1);
    assert.equal(new Request("http://e.com/" + lone).url, "http://e.com/%EF%BF%BD");
    assert.equal(select.get(lone, lone).h, "EFBFBD");
    await assert.rejects(import("./hook-malformed.json", { with: { type: "json" } }), SyntaxError);
    check(require("./hook-cjs-string.json"));
    check(require("./hook-cjs-bytes.json"));
  } finally {
    hook.deregister();
    db.close();
  }
})().catch(error => { console.error(error); process.exitCode = 1; });
