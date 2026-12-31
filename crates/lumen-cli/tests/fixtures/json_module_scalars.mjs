import assert from "node:assert/strict";
import { DatabaseSync } from "node:sqlite";
import config from "./raw.json" with { type: "json" };

const scalar = "\u{10ffff}";
assert.equal(config.value, scalar);
assert.equal(config.value.length, 2);
assert.equal(config.value.codePointAt(0), 0x10ffff);
assert.equal(config[scalar], "property");
assert.equal(new URL(config.url).href, "http://e.com/%F4%8F%BF%BF");
assert.equal(new Request(config.url).url, "http://e.com/%F4%8F%BF%BF");
assert.equal(config.escaped, scalar);
assert.equal(config.lone, "\udfff");
assert.equal(config.ordinary, "é");
const db = new DatabaseSync(":memory:");
const row = db.prepare("SELECT hex(?) AS h, length(?) AS n").get(config.value, config.value);
assert.equal(row.h, "F48FBFBF");
assert.equal(row.n, 1);
db.close();

const dynamic = (await import("./dynamic.json", { with: { type: "json" } })).default;
assert.equal(dynamic.value, scalar);
assert.equal(dynamic[scalar], "property");
const withBom = (await import("./bom.json", { with: { type: "json" } })).default;
assert.equal(withBom.value, scalar);
const invalid = (await import("./invalid.json", { with: { type: "json" } })).default;
assert.equal(invalid.value, "\ufffd");
await assert.rejects(import("./malformed.json", { with: { type: "json" } }), SyntaxError);
