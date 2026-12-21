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
