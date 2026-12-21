import assert from "node:assert/strict";
import querystring from "node:querystring";

assert.equal(querystring.unescape("a+b%2B"), "a+b+");
assert.equal(querystring.unescape("%C4%91%E1%BB%8F"), "đỏ");
assert.equal(querystring.unescape("%41%ZZ%20%42"), "A%ZZ B");
assert.equal(querystring.unescape("%E0%A4%A"), "\uFFFD%A");

const form = querystring.parse("a+b=x+y%2B&a+b=%41%ZZ+%42&x=%E0%A4%A");
assert.equal(Object.getPrototypeOf(form), null);
assert.deepEqual(form["a b"], ["x y+", "A%ZZ B"]);
assert.equal(form.x, "\uFFFD%A");

assert.equal(querystring.parse("a+b::x+y%GG", "|", "::")["a b"], "x y%GG");

const raw = querystring.parse("đ+%ZZ=ỏ+%GG");
assert.equal(raw["đ %ZZ"], "ỏ %GG");
assert.equal(querystring.unescape("đ%ZZ"), "\u0011%ZZ");

// A plus interrupts the encoded-byte scan in a key, but not in a value.
const splitEscape = querystring.parse("đ%4+1=đ%4+1");
assert.equal(splitEscape["đ%4 1"], "\u0011%4 1");
