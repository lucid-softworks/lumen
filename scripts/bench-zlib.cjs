// Run with a release build of lumen-cli. Time the public API, including Buffer copies.
// Pass a method name (e.g. gunzipSync) to measure it in a fresh process.
const zlib = require("node:zlib");
const only = process.argv[2];
const input = Buffer.from("0123456789abcdef".repeat(64));
for (const [encode, decode] of [
  ["deflateSync", "inflateSync"],
  ["deflateRawSync", "inflateRawSync"],
  ["gzipSync", "gunzipSync"],
]) {
  if (only && only !== encode && only !== decode) continue;
  const compressed = zlib[encode](input);
  if (zlib[decode](compressed).toString() !== input.toString()) {
    throw new Error(encode + " round trip failed");
  }
  for (const name of [encode, decode]) {
    if (only && only !== name) continue;
    const fn = zlib[name];
    const data = name === encode ? input : compressed;
    const expected = name === encode ? compressed.length : input.length;
    for (let i = 0; i < 500; i++) fn(data);
    const iterations = 10000;
    let bytes = 0;
    const start = performance.now();
    for (let i = 0; i < iterations; i++) bytes += fn(data).length;
    const elapsed = performance.now() - start;
    if (bytes !== iterations * expected) throw new Error(name + " length mismatch");
    console.log(name + " " + Math.round(iterations * 1000 / elapsed) + " ops/s");
  }
}
