// Run with each release CLI, alternating order between pairs. Times are ms per batch.
const { isUtf8, isAscii } = require("node:buffer");
const text = "0123456789abcdef".repeat(256);
const bytes = Buffer.from(text);
const copy = Buffer.from(text);
const hex = text.repeat(2);
const cases = {
  hex: () => bytes.toString("hex").length + Buffer.from(hex, "hex").length,
  base64: () => bytes.toString("base64").length + bytes.toString("base64url").length,
  latin1: () => bytes.toString("ascii").length + Buffer.from(text, "latin1").length,
  utf16: () => bytes.toString("utf16le").length + Buffer.from(text, "ucs2").length,
  search: () => bytes.indexOf("xyz") + bytes.lastIndexOf("xyz"),
  compare: () => Buffer.compare(bytes, copy) + Number(bytes.equals(copy)),
  validate: () => Number(isUtf8(bytes)) + Number(isAscii(bytes)),
  byteLength: () => Buffer.byteLength(text) + Buffer.byteLength(text, "base64"),
};
for (const [name, run] of Object.entries(cases)) {
  const expected = run();
  const start = performance.now();
  let sum = 0;
  for (let i = 0; i < 20; i++) sum += run();
  const elapsed = performance.now() - start;
  if (sum !== expected * 20) throw Error(name);
  console.log(name, elapsed, sum);
}
