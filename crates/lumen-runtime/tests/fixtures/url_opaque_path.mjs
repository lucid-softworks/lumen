// Only the last trailing space is encoded before a query or fragment.
for (const [input, path, suffix] of [
  ["data:foo  ?q", "foo %20", "?q"],
  ["custom:a b   #fragment", "a b  %20", "#fragment"],
  ["mailto:a ?#f", "a%20", "?#f"],
  ["data:x #", "x%20", "#"],
  ["data:a%20?q#f", "a%20", "?q#f"],
  ["data:foo  bar", "foo  bar", ""],
  ["data:foo  ", "foo", ""],
]) {
  const url = new URL(input);
  const base = url.protocol + path;
  if (url.pathname !== path || url.href !== base + suffix) {
    throw new Error(input + ": unexpected initial URL " + url.href);
  }

  url.search = "";
  url.hash = "";
  if (url.pathname !== path || url.href !== base) {
    throw new Error(input + ": unexpected URL after clearing components: " + url.href);
  }
}

// Opaque paths use the C0 encode set, not the hierarchical path encode set.
for (const [input, expected] of [
  ["mailto:𐌀", "%F0%90%8C%80"],
  ["note:x/\u0000é\u007f\u0080", "x/%00%C3%A9%7F%C2%80"],
  ['note:a b<>{}^`"%20%zz', 'a b<>{}^`"%20%zz'],
  ["note:é  ?q", "%C3%A9 %20"],
  ["\u0001note:β\u001f", "%CE%B2"],
]) {
  const url = new URL(input);
  if (url.pathname !== expected || new URL(url.href).href !== url.href) {
    throw new Error(input + ": unexpected opaque path " + url.pathname);
  }
}

const resolved = new URL("#new", "note:é\u00a0");
if (resolved.href !== "note:%C3%A9%C2%A0#new") {
  throw new Error("fragment changed opaque base path: " + resolved.href);
}

// DEL is data, not a trimmable C0 control, in hierarchical paths too.
if (new URL("https://example.test/\u007f").pathname !== "/%7F") {
  throw new Error("trailing DEL was discarded");
}
