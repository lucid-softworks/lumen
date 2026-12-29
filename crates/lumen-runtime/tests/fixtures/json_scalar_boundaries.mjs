import assert from "node:assert/strict";
import { DatabaseSync } from "node:sqlite";

const cases = [
  ["\\udbff\\ud7ff", "\udbff\ud7ff"], // a lone high surrogate followed by a BMP unit
  ["\\udbff\\udfff", "\u{10ffff}"],
  ["\\udbff\\ud800", "\udbff\ud800"], // two lone high surrogates
  ["\\udbfe\\udfff", "\u{10fbff}"],
  ["\\udbfe\\udc00", "\u{10f800}"],
  ["\\udbfd\\udfff", "\u{10f7ff}"],
  ["\\udbff\\udc00", "\u{10fc00}"],
  ["\\ud83d\\ude00", "\u{1f600}"],
  ["\\udfff", "\udfff"],
  ["\\udbff\\udfff\\ud800", "\u{10ffff}\ud800"],
];
const db = new DatabaseSync(":memory:");
const select = db.prepare("SELECT hex(?) AS h, length(?) AS n");
for (const [escaped, expected] of cases) {
  const json = '{"value":"' + escaped + '","' + escaped + '":"property"}';
  for (const result of [JSON.parse(json), await new Response(json).json()]) {
    assert.equal(result.value, expected);
    assert.equal(result.value.length, expected.length);
    assert.equal(result[expected], "property");
    assert.deepEqual(Object.keys(result), ["value", expected]);
  }
}
const reviverKeys = [];
const reviverResult = JSON.parse('{"\\udbff\\udfff":"\\udbff\\udfff"}', (key, value) => {
  reviverKeys.push(key);
  return value;
});
assert.deepEqual(reviverKeys, ["\u{10ffff}", ""]);
assert.equal(reviverResult["\u{10ffff}"], "\u{10ffff}");
const json = '{"url":"http://e.com/\\udbff\\udfff","value":"\\udbff\\udfff"}';
for (const result of [JSON.parse(json), await new Response(json).json()]) {
  assert.equal(result.value.length, 2);
  assert.equal(result.value.codePointAt(0), 0x10ffff);
  assert.equal(new URL(result.url).href, "http://e.com/%F4%8F%BF%BF");
  assert.equal(new Request(result.url).url, "http://e.com/%F4%8F%BF%BF");
  const row = select.get(result.value, result.value);
  assert.equal(row.h, "F48FBFBF");
  assert.equal(row.n, 1);
}
db.close();
