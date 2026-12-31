import assert from "node:assert/strict";

for (const [raw, expected] of [
  ["%FF", "\uFFFD"],
  ["%E0%A4%A", "\uFFFD%A"],
  ["%41%ZZ", "A%ZZ"],
  ["%F4%90%80%80", "\uFFFD\uFFFD\uFFFD\uFFFD"],
  ["%E2%28%A1", "\uFFFD(\uFFFD"],
  ["%%61%2", "%a%2"],
  ["%+1%20%2b+", "% 1 + "],
  ["%25%32%30", "%20"],
  ["%ef%bb%bf%zz", "\uFEFF%zz"],
  ["%F4%8F%BF%BF%FF", "\u{10ffff}\uFFFD"],
  ["%00%2F%E2%82%AC%", "\0/€%"],
  ["%e2%82%ac+%2B%", "€ +%"],
  ["%ED%A0%80%2B", "\uFFFD\uFFFD\uFFFD+"],
  ["%41%ZZ%42", "A%ZZB"],
]) {
  assert.equal(new URLSearchParams("a=" + raw).get("a"), expected, raw);
}

const url = new URL("https://example.test/?%61%Z=%26%3D%FF&%61%Z=two+words");
const params = url.searchParams;
assert.deepEqual(params.getAll("a%Z"), ["&=\uFFFD", "two words"]);
assert.equal(params.toString(), "a%25Z=%26%3D%EF%BF%BD&a%25Z=two+words");
url.search = "?a=%41%ZZ";
assert.equal(params.get("a"), "A%ZZ");
assert.equal(new URLSearchParams("a=東京+%41%25").get("a"), "東京 A%");

const response = new Response("label=%E2%82%AC+%zz&label=%FF", {
  headers: { "Content-Type": "application/x-www-form-urlencoded" },
});
assert.deepEqual((await response.formData()).getAll("label"), ["€ %zz", "\uFFFD"]);

// Only the form parser decodes percent escapes. The URI global remains strict.
assert.equal(new URLSearchParams([["a", "%41%ZZ"]]).get("a"), "%41%ZZ");
assert.throws(() => decodeURIComponent("%41%ZZ"), URIError);
