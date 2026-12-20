// Generate once with Node, then pass the same fixture prefix to each runtime.
// node scripts/bench-zlib-payloads.cjs generate /tmp/zlib-fixtures
// lumen-cli scripts/bench-zlib-payloads.cjs /tmp/zlib-fixtures/logs-65536
const fs = require("node:fs");
const zlib = require("node:zlib");
const pairs = [
  ["deflateSync", "inflateSync"],
  ["deflateRawSync", "inflateRawSync"],
  ["gzipSync", "gunzipSync"],
];

function generate(dir) {
  fs.mkdirSync(dir, { recursive: true });
  let seed = 12345;
  function random() {
    seed ^= seed << 13;
    seed ^= seed >>> 17;
    seed ^= seed << 5;
    return seed >>> 0;
  }
  const size = 1024 * 1024;
  const noise = Buffer.alloc(size);
  for (let i = 0; i < size; i++) noise[i] = random() & 255;
  let logs = "";
  for (let i = 0; logs.length < size; i++) {
    logs += JSON.stringify({
      id: i, path: "/items/" + random() % 10000, user: random() % 100000,
      status: random() % 10 ? 200 : 404, duration: random() % 1000,
    }) + "\n";
  }
  const repeated = Buffer.from("0123456789abcdef".repeat(size / 16));
  for (const [kind, source] of Object.entries({ repeated, logs: Buffer.from(logs), noise })) {
    for (const length of [65536, size]) {
      const prefix = dir + "/" + kind + "-" + length;
      const input = source.subarray(0, length);
      fs.writeFileSync(prefix, input);
      for (const [encode] of pairs) fs.writeFileSync(prefix + "." + encode, zlib[encode](input));
    }
  }
}

function run(prefix) {
  const input = fs.readFileSync(prefix);
  for (const [encode, decode] of pairs) {
    const fixture = fs.readFileSync(prefix + "." + encode);
    const own = zlib[encode](input);
    if (!zlib[decode](own).equals(input) || !zlib[decode](fixture).equals(input)) {
      throw new Error(encode + " round trip failed");
    }
    for (const name of [encode, decode]) {
      const fn = zlib[name];
      const data = name === encode ? input : fixture;
      const expected = name === encode ? own.length : input.length;
      // Calibrate independently so slow codecs and fast paths get useful samples.
      let n = 1;
      let elapsed;
      let total;
      do {
        total = 0;
        const start = performance.now();
        for (let i = 0; i < n; i++) total += fn(data).length;
        elapsed = performance.now() - start;
        if (total !== expected * n) throw new Error(name + " length mismatch");
        if (elapsed >= 25 || n === 8192) break;
        n *= 2;
      } while (n <= 8192);
      const mib = n * input.length / 1048576;
      console.log([name, (mib * 1000 / elapsed).toFixed(2), data.length, expected, n].join(","));
    }
  }
}

if (process.argv[2] === "generate") generate(process.argv[3]);
else run(process.argv[2]);
