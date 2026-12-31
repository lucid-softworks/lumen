import assert from "node:assert/strict";
import { parse } from "node:url";

for (const authority of [
  "example.test:abc", "example.test:80abc", "example.test:-1", "user@example.test:abc",
  "example.test:8080:90", "[::1]:abc",
]) {
  assert.throws(() => parse("http://" + authority + "/"), { code: "ERR_INVALID_ARG_VALUE" });
}
for (const [authority, hostname, host, port] of [
  ["example.test", "example.test", "example.test", null],
  ["example.test:", "example.test", "example.test", null],
  ["example.test:00080", "example.test", "example.test:00080", "00080"],
  ["user:pass@example.test:9", "example.test", "example.test:9", "9"],
  ["[::1]", "::1", "[::1]", null],
  ["[::1]:8080", "::1", "[::1]:8080", "8080"],
]) {
  const url = parse("http://" + authority + "/path:abc");
  assert.deepEqual([url.hostname, url.host, url.port, url.pathname], [hostname, host, port, "/path:abc"]);
}
