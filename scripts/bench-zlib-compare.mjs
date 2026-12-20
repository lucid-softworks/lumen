// From the repo root, run node scripts/bench-zlib-compare.mjs <lumen-cli> <bun> [previous-lumen-cli]
// The optional previous binary participates in the isolated 1 KiB runs only.
// Set ZLIB_ROUNDS=15 for a longer comparison on the 64 KiB and 1 MiB fixtures.
// Use taskset on the parent process to pin all runtimes to the same CPU.
import { execFileSync } from "node:child_process";
import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [, , lumen, bun, previous] = process.argv;
if (!lumen || !bun) throw new Error("Pass paths to lumen-cli and bun");
const rounds = Number(process.env.ZLIB_ROUNDS ?? 5);
if (!Number.isSafeInteger(rounds) || rounds < 1) throw new Error("ZLIB_ROUNDS must be a positive integer");
const runtimes = { Lumen: lumen, Node: process.execPath, Bun: bun };
if (previous) runtimes.Previous = previous;
const names = Object.keys(runtimes);
const dir = mkdtempSync(join(tmpdir(), "lumen-zlib-"));
console.log("Results directory", dir);
const fixtures = join(dir, "fixtures");
const run = (exe, script, ...args) =>
  execFileSync(exe, ["scripts/" + script, ...args], { encoding: "utf8" }).trim();
run(process.execPath, "bench-zlib-payloads.cjs", "generate", fixtures);

const methods = ["deflateSync", "inflateSync", "deflateRawSync", "inflateRawSync", "gzipSync", "gunzipSync"];
const samples = new Map();
const raw = ["round,runtime,kind,bytes,method,rate,input_bytes,output_bytes,iterations"];
function record(round, name, kind, size, line) {
  const [method, value] = line.split(",");
  const rate = Number(value);
  if (!methods.includes(method) || !Number.isFinite(rate) || rate <= 0) {
    throw new Error("Unexpected benchmark output " + line);
  }
  raw.push([round, name, kind, size, line].join(","));
  const key = [kind, size, method, size === 1024 ? "ops/s" : "MiB/s"].join(",");
  if (!samples.has(key)) samples.set(key, Object.fromEntries(names.map(n => [n, []])));
  samples.get(key)[name].push(rate);
}

for (let round = 0; round < 8; round++) {
  for (const method of methods) {
    for (let k = 0; k < names.length; k++) {
      const name = names[(round + k) % names.length];
      const [label, rate] = run(runtimes[name], "bench-zlib.cjs", method).split(/\s+/);
      record(round, name, "repeated", 1024, [label, rate, "", "", 10000].join(","));
    }
  }
}
for (let round = 0; round < rounds; round++) {
  for (const size of [65536, 1048576]) {
    for (const kind of ["repeated", "logs", "noise"]) {
      for (let k = 0; k < 3; k++) {
        const name = names[(round + k) % 3];
        const prefix = join(fixtures, kind + "-" + size);
        for (const line of run(runtimes[name], "bench-zlib-payloads.cjs", prefix).split(/\r?\n/)) {
          record(round, name, kind, size, line);
        }
      }
    }
  }
}
writeFileSync(join(dir, "samples.csv"), raw.join("\n") + "\n");
const medians = ["kind,bytes,method,units," + names.join(",")];
let nodeWins = 0, bunWins = 0;
for (const [key, group] of samples) {
  const small = key.endsWith("ops/s");
  const values = names.map(name => {
    if (!small && name === "Previous") return "";
    const rates = group[name].sort((a, b) => a - b);
    if (rates.length !== (small ? 8 : rounds)) throw new Error("Missing measurements for " + key);
    const mid = Math.floor(rates.length / 2);
    return rates.length % 2 ? rates[mid] : (rates[mid - 1] + rates[mid]) / 2;
  });
  if (values[0] > values[1]) nodeWins++;
  if (values[0] > values[2]) bunWins++;
  medians.push([key, ...values].join(","));
}
if (samples.size !== 42) throw new Error("Incomplete benchmark suite");
writeFileSync(join(dir, "medians.csv"), medians.join("\n") + "\n");
console.log("Lumen wins against Node", nodeWins, "and against Bun", bunWins, "out of 42");
