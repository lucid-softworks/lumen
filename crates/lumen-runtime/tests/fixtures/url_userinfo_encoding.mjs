import assert from "node:assert/strict";

// Encode raw Unicode, C0 controls/DEL, and userinfo punctuation, not well-formed
// or malformed existing percent escapes. Preserve the first colon as separator.
for (const [input, username, password, href] of [
  ["https://é:💩@example.test/", "%C3%A9", "%F0%9F%92%A9", "https://%C3%A9:%F0%9F%92%A9@example.test/"],
  ["http://::@c@d:2", "", "%3A%40c", "http://:%3A%40c@d:2/"],
  ["https://@test@test@example.test", "%40test%40test", "", "https://%40test%40test@example.test/"],
  ["foo://a[\\] ;|=:b\u0000\u007f@h/x", "a%5B%5C%5D%20%3B%7C%3D", "b%00%7F", "foo://a%5B%5C%5D%20%3B%7C%3D:b%00%7F@h/x"],
  ["http://user%2f%zz:pass%40@host/", "user%2f%zz", "pass%40", "http://user%2f%zz:pass%40@host/"],
  ["https://a:'!$&()*+,~_@host/", "a", "'!$&()*+,~_", "https://a:'!$&()*+,~_@host/"],
]) {
  const url = new URL(input);
  assert.equal(url.username, username);
  assert.equal(url.password, password);
  assert.equal(url.href, href);
  assert.equal(new URL(url.href).href, href);
  assert.equal(URL.parse(input).href, href);
}

// Relative references and setters must not undo or double-encode credentials.
const url = new URL("../b", "https://é:p:@h/a/x?q#f");
assert.equal(url.href, "https://%C3%A9:p%3A@h/b");
url.pathname = "/next";
url.search = "?x=1";
url.hash = "#ok";
assert.equal(url.href, "https://%C3%A9:p%3A@h/next?x=1#ok");
assert.equal(new URL("mailto:é@host").href, "mailto:%C3%A9@host");
