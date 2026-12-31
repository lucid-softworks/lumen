import assert from "node:assert";
import { fileURLToPath, pathToFileURL } from "node:url";

// Internationalized hosts are mapped to their ASCII form.
const url = new URL("https://bücher.example/?a=1");
assert.strictEqual(url.hostname, "xn--bcher-kva.example");
assert.strictEqual(url.origin, "https://xn--bcher-kva.example");
assert.strictEqual(new URL("//日本語。ＪＰ/x", url).href, "https://xn--wgv71a119e.jp/x");

// The query stays live after the host was mapped.
url.searchParams.append("b", "é");
assert.strictEqual(url.href, "https://xn--bcher-kva.example/?a=1&b=%C3%A9");
url.search = "?c=2";
assert.strictEqual(url.searchParams.get("c"), "2");

// The mapping must not move the end of the host.
for (const input of ["http://a＠b/", "http://a／b/", "http://a：80/", "http://a:+1/"]) {
  assert.throws(() => new URL(input), TypeError, input);
}

for (const [input, base, href] of [
  ["file:///a b/é", undefined, "file:///a%20b/%C3%A9"],
  ["file:///a/%2e%2E/b", undefined, "file:///b"],
  ["file://localhost/x", undefined, "file:///x"],
  ["..", "file:///C:/a", "file:///C:/"],
  ["/x", "file:///C:/a", "file:///C:/x"],
]) {
  const file = new URL(input, base);
  assert.strictEqual(file.href, href);
  assert.strictEqual(file.origin, "null");
}
const path = process.platform === "win32" ? "C:\\a b\\é#?%.js" : "/a b/é#?%.js";
assert.strictEqual(fileURLToPath(pathToFileURL(path)), path);

assert.strictEqual(new URL("custom://host/x").origin, "null");
assert.strictEqual(new URL("blob:https://a.example/id").origin, "https://a.example");
