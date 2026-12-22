import assert from "node:assert/strict";

const url = "https://example.test/";
const defaults = new Request(url);
assert.equal(defaults.credentials, "same-origin");
for (const credentials of ["omit", "same-origin", "include"]) {
  const request = new Request(url, { credentials });
  assert.equal(request.credentials, credentials);
  assert.equal(new Request(request).credentials, credentials);
  assert.equal(new Request(request, { credentials: undefined }).credentials, credentials);
  assert.equal(request.clone().credentials, credentials);
  assert.equal(new Request(request, { credentials: "include" }).credentials, "include");
  assert.equal(request.credentials, credentials);
}
assert.equal(new Request(url, { credentials: { toString: () => "omit" } }).credentials, "omit");
for (const credentials of [null, "", "Include", "never"]) {
  assert.throws(() => new Request(url, { credentials }), TypeError);
}
