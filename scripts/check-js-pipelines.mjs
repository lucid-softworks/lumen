// node scripts/check-js-pipelines.mjs BEFORE AFTER [path/to/bn.js/lib/bn.js]
import { execFileSync } from "node:child_process";
import { deepStrictEqual } from "node:assert";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [before, after, library] = process.argv.slice(2);
if (!before || !after) throw Error("Supply baseline and candidate Lumen binaries");
const source = ["bench-js-pipelines.js", "bench-js-stages.js"]
  .map(file => readFileSync(new URL(file, import.meta.url), "utf8")).join("\n");
const dir = mkdtempSync(join(tmpdir(), "lumen-pipelines-"));
const path = join(dir, "run.js");

function compare(code, interpret) {
  writeFileSync(path, code);
  const engines = [[before], [after], [process.execPath]];
  if (interpret) engines.push([after, "--tier=interp"]);
  let expected;
  for (const [engine, ...args] of engines) {
    const output = execFileSync(engine, [...args, path], { encoding: "utf8" }).trim();
    const rows = output.split("\n").map(line => line.split(" "));
    const values = rows.map(([name, , ...data]) => [name, ...data]);
    if (expected) deepStrictEqual(values, expected);
    expected = values;
    console.log(engine, ...args, ...rows.map(([name, time]) => name + "=" + time + "ms"));
  }
}

function arithmetic(iterations) {
  var BN = module.exports;
  var bytes = [], seed = 18382;
  for (var j = 0; j < 80; ++j) {
    seed = (seed * 1664525 + 1013904223) >>> 0;
    bytes.push(seed >>> 24);
  }
  var x = new BN(bytes), y = new BN(bytes.slice().reverse()), z = new BN(1);
  var now = Date.now();
  for (var i = 0; i < iterations; ++i) {
    z = z.add(x.mul(y)).ushrn(7);
    x = x.addn(i & 255);
  }
  console.log("bn", Date.now() - now, z.toString(16));
}

try {
  for (const seed of [73, 901, 771, 229, 1482, 1984, 4713]) {
    const short = seed === 73 || seed === 901;
    compare(`var seed=${seed}, rounds=${short ? 105 : 60000};\n${source}`, short);
  }
  if (library) {
    const bn = readFileSync(library, "utf8");
    for (const count of [100, 10000, 10000, 10000, 10000, 10000]) {
      compare(`var module={};\n${bn}\n(${arithmetic})(${count});`, count === 100);
    }
  }
} finally {
  rmSync(dir, { recursive: true, force: true });
}
