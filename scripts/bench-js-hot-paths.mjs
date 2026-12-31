// Usage: node scripts/bench-js-hot-paths.mjs BASE_CLI NEW_CLI [BUN]
// Node supplies bundled Acorn and input source files. No package install.
// Each process warms up, then times JS execution (excluding verification).
import { execFileSync } from "node:child_process";
import { mkdtempSync, writeFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [, , base, lumen, bun = "bun"] = process.argv;
if (!lumen) throw Error("Provide base and candidate release CLI paths");
const natives = process.binding("natives");
const acorn = natives["internal/deps/acorn/acorn/dist/acorn"];
const files = ["path", "events", "querystring"].map(k => natives[k]);
if (!acorn || files.some(s => !s)) throw Error("Use Node with bundled Acorn and core sources");

function workloads(parser, files) {
  function parse() {
    return files.map(source => parser.parse(source, {ecmaVersion: "latest"}));
  }
  function encode(ast) {
    return ast.map(o => JSON.stringify(o)).join("\n");
  }
  function hash(str) {
    let v = 0;
    for (let i = 0; i < str.length; i++) v = (Math.imul(31, v) + str.charCodeAt(i)) | 0;
    return [v, str.length].join("/");
  }
  function measure(fn, n, serialize) {
    let x = fn();
    const check = hash(serialize(x));
    const start = Date.now();
    for (let i = 0; i < n; i++) x = fn();
    const elapsed = Date.now() - start;
    if (hash(serialize(x)) !== check) throw Error("Output changed");
    return {elapsed, check};
  }
  // Introduce two further layouts after the stable field workload has
  // warmed up. The same fields have different offsets in each layout.
  function read(record) {
    return record.count + record.text.length + record.adjust();
  }
  function adjust() { return this.bias; }
  function accumulate(record, delta) { record.count += delta; }
  function fields(mixed) {
    const rows = [
      {count:0, text:"one", bias:2, adjust},
      {text:"second", bias:3, count:0, adjust},
      {bias:7, count:0, text:"three", adjust}
    ];
    let sum = 0;
    for (let i = 0; i < 200000; ++i) {
      const row = rows[mixed ? i % 3 : 0];
      accumulate(row, i & 3);
      sum += read(row);
    }
    return sum;
  }
  const ast = parse();
  const input = JSON.stringify(ast[0]);
  const rows = Array.from({length: 5000}, (_, i) =>
    ({id: i, name: "record" + i, active: i % 2 === 0, score: i * 0.25}));
  console.log(JSON.stringify({
    acorn10: measure(parse, 10, encode),
    stringifyAst45: measure(() => encode(ast), 45, x => x),
    parseJson120: measure(() => JSON.parse(input), 120, x => JSON.stringify(x)),
    stringifyRows350: measure(() => JSON.stringify(rows), 350, x => x),
    stableFields: measure(() => fields(false), 10, String),
    mixedFields: measure(() => fields(true), 10, String)
  }));
}

// Emit exactly the timed input for single-engine profiling in a separate run.
const program = "var exports = {}, module = {exports: exports};\n" + acorn +
  "\n(" + workloads + ")(exports," + JSON.stringify(files) + ");";
if (base === "--emit") {
  writeFileSync(lumen, program, { flag: "wx" });
  process.exit(0);
}

const dir = mkdtempSync(join(tmpdir(), "engine-check-"));
try {
  const script = join(dir, "run.js");
  writeFileSync(script, program);
  const engines = [
    ["Base", base, "--tier=jit"],
    ["Node", process.execPath],
    ["Bun", bun],
    ["Lumen", lumen, "--tier=jit"]
  ];
  const run = ([, binary, ...args]) => JSON.parse(execFileSync(binary, [...args, script],
    { encoding: "utf8", stdio: ["ignore", "pipe", "inherit"], timeout: 120000 }));
  const count = 9;
  const rounds = engines.map(() => []);
  for (let r = 0; r < count; r++) {
    for (let j = 0; j < engines.length; j++) {
      const i = (r + j) % engines.length;
      rounds[i].push(run(engines[i]));
    }
  }
  const medians = {};
  for (const key of Object.keys(rounds[0][0])) {
    if (new Set(rounds.flat().map(r => r[key].check)).size !== 1)
      throw Error("Mismatch across engines for " + key);
    medians[key] = Object.fromEntries(engines.map(([name], i) =>
      [name, rounds[i].map(r => r[key].elapsed).sort((a, b) => a - b)[Math.floor(count / 2)]]));
  }
  console.log("Median milliseconds on " + process.version + " input");
  console.table(medians);
  console.log(JSON.stringify(Object.fromEntries(engines.map(([name], i) => [name, rounds[i]]))));
} finally {
  rmSync(dir, {recursive:true, force:true});
}
