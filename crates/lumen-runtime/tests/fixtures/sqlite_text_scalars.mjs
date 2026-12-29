import assert from "node:assert/strict";
import { DatabaseSync } from "node:sqlite";
const db = new DatabaseSync(":memory:");
db.exec("CREATE TABLE t(value TEXT)");
const insert = db.prepare("INSERT INTO t VALUES (?)");
const select = db.prepare("SELECT value, hex(value) AS h, length(value) AS n FROM t");
const cases = [
  ["\u{10f7ff}", [0xf4,0x8f,0x9f,0xbf], "F48F9FBF", 1],
  ["\u{10f800}", [0xf4,0x8f,0xa0,0x80], "F48FA080", 1],
  ["\u{10fc00}", [0xf4,0x8f,0xb0,0x80], "F48FB080", 1],
  ["\u{10ffff}", [0xf4,0x8f,0xbf,0xbf], "F48FBFBF", 1],
  ["a\u0000b", [97,0,98], "610062", 1],
  ["é", [0xc3,0xa9], "C3A9", 1],
];
for(const [text, raw, hex, count] of cases){
  for(const input of [text, new TextDecoder().decode(Uint8Array.from(raw))]){
    db.exec("DELETE FROM t");
    insert.run(input);
    const row=select.get();
    assert.equal(row.h,hex);
    assert.equal(row.n,count);
    assert.equal(row.value,text);
  }
}
for (const [input, expected, hex] of [
  ["\ud800", "\ufffd", "EFBFBD"],
  ["\u{10ffff}\udfff", "\u{10ffff}\ufffd", "F48FBFBFEFBFBD"],
]) {
  db.exec("DELETE FROM t");
  insert.run(input);
  const row=select.get();
  assert.equal(row.value,expected);
  assert.equal(row.h,hex);
}
// Decoder text also crosses SQLite's SQL source and parameter/column name boundary.
const decoded = new TextDecoder().decode(Uint8Array.of(0xf4,0x8f,0xbf,0xbf));
db.exec("DELETE FROM t");
db.exec("INSERT INTO t VALUES ('" + decoded + "')");
const row = select.get();
assert.equal(row.h,"F48FBFBF");
assert.equal(row.n,1);
assert.equal(row.value,decoded);
const literal = db.prepare("SELECT hex('" + decoded + "') AS h, length('" + decoded + "') AS n").get();
assert.equal(literal.h,"F48FBFBF");
assert.equal(literal.n,1);
const name="$" + decoded, alias="column_" + decoded;
const named = db.prepare("SELECT " + name + ' AS "' + alias + '"').get({[name]:decoded});
assert.deepEqual(Object.keys(named),[alias]);
assert.equal(named[alias],decoded);
db.close();
