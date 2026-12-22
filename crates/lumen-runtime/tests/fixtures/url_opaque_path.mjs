// Opaque paths encode only the space immediately before a query or fragment.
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
