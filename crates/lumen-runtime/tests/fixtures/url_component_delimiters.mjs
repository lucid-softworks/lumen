import assert from "node:assert/strict";
import { urlToHttpOptions } from "node:url";

const base = "http://example.test/item";
for (const [suffix, search, hash] of [
  ["", "", ""],
  ["?", "", ""],
  ["#", "", ""],
  ["?#", "", ""],
  ["?v#", "?v", ""],
  ["?#f", "", "#f"],
  ["??##", "??", "##"],
]) {
  const url = new URL(base + suffix);
  assert.equal(url.search, search, url.href);
  assert.equal(url.hash, hash, url.href);
  assert.equal(url.href, base + suffix);
  assert.equal(urlToHttpOptions(url).path, "/item" + search);
}

const url = new URL(base + "?v=old#one");
const params = url.searchParams;
url.search = "?";
url.hash = "#";
assert.equal(params.toString(), "");
assert.equal(url.search, "");
assert.equal(url.hash, "");
assert.equal(String(url), base + "?#");
params.append("v", "new");
assert.equal(url.href, base + "?v=new#");
url.hash = "";
url.search = "";
assert.equal(url.href, base);

// A bare fragment is forbidden on a WebSocket even though URL.hash hides it.
assert.throws(() => new WebSocket("ws://example.test/path#"), {name: "SyntaxError"});

// A dispatcher, in contrast to urlToHttpOptions, sees the serialized query.
for (const [suffix, expected] of [["?#ignored", "/item?"], ["?v=%23#f", "/item?v=%23"], ["#?", "/item"]]) {
  let path;
  const dispatcher = { dispatch(options, handler) {
    path = options.path;
    handler.onError(new Error("no network"));
    return true;
  } };
  await assert.rejects(fetch(base + suffix, {dispatcher}));
  assert.equal(path, expected);
}
