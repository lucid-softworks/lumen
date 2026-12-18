// Run after cargo build --release -p lumen-cli. Set BUN or LUMEN to override paths.
// Progress goes to stderr. Redirect stdout to save all samples as JSON.
import { spawnSync } from "node:child_process";
import { mkdtempSync, rmSync, statSync, writeFileSync } from "node:fs";
import { cpus, tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

function executable(path) {
  return /[\\/]/.test(path) ? resolve(path) : path;
}
const lumen = executable(process.env.LUMEN || fileURLToPath(new URL("../target/release/lumen-cli", import.meta.url)));
const bun = executable(process.env.BUN || "bun");
const node = process.execPath;
const env = { ...process.env };
delete env.LUMEN_TIER;
delete env.LUMEN_TIER_THRESHOLD;
delete env.NODE_OPTIONS;

// Keep the numeric case eligible for direct lowering. The class and for-of
// case exercises the linked backend, and JSON crosses the built-in API.
const workloads = {
  startup: 'console.log("ready");',
  arithmetic: `
    function kernel(seed) {
      let x = seed + 1;
      for (let i = 0; i < 20000; i++) x = (x * 33 + i) & 0x7fffffff;
      return x;
    }`,
  classes: `
    class Counter {
      #value = 0;
      add(n) { this.#value += n; }
      total() { return this.#value; }
    }
    const items = [];
    for (let i = 0; i < 2000; i++) items.push(i & 255);
    function kernel(seed) {
      const counter = new Counter();
      for (const item of items) counter.add(item + seed);
      return counter.total();
    }`,
  methods: `
    class Scale {
      constructor(factor) { this.factor = factor; }
      apply(x, bias) { return x * this.factor + bias; }
    }
    class Shift {
      constructor(offset) { this.offset = offset; }
      apply(x, bias) { return x + this.offset - bias; }
    }
    const ops = [new Scale(3), new Shift(7)];
    function kernel(seed) {
      let value = seed;
      for (let i = 0; i < 2000; i++) {
        const op = ops[i & 1];
        value = op.apply(value, i) & 65535;
      }
      return value;
    }`,
  json: `
    const records = [];
    for (let i = 0; i < 500; i++) records.push({ id: i, name: "row-" + i, active: i % 2 === 0 });
    const input = JSON.stringify(records);
    function kernel(seed) {
      const rows = JSON.parse(input);
      rows[seed].name = "updated";
      return JSON.stringify(rows).length + rows[seed].id;
    }`,
};

// Each process runs a time-based warmup and one timed window. Every timed
// invocation consumes a rotating input and checks its result. Also compare
// all four reference values across runtimes outside the timed window.
function measure(ms, expected) {
  let count = 0;
  const start = performance.now();
  let elapsed = 0;
  while (elapsed < ms) {
    const seed = count & 3;
    if (kernel(seed) !== expected[seed]) throw new Error("unstable checksum");
    count++;
    elapsed = performance.now() - start;
  }
  return [elapsed * 1000 / count, count];
}

const warmupMs = 150;
const sampleMs = 250;
const startupRuns = 31;
const kernelRuns = 7;
const driver = `
  ${measure}
  const expected = [kernel(0), kernel(1), kernel(2), kernel(3)];
  measure(${warmupMs}, expected);
  const sample = measure(${sampleMs}, expected);
  console.log(expected.join(","), sample[0], sample[1]);
`;
const engines = ["Node", "Bun", "Bun compiled", "Lumen", "Lumen image", "Lumen native"];
const suffix = process.platform === "win32" ? ".exe" : "";

function run([program, ...args], timeout = 30000, cwd) {
  const start = performance.now();
  const result = spawnSync(program, args, { cwd, env, encoding: "utf8", timeout, killSignal: "SIGKILL" });
  const ms = performance.now() - start;
  if (result.error) throw result.error;
  if (result.status !== 0) throw Error([program, ...args, result.signal, result.stderr].join(" "));
  return { output: result.stdout.trim(), ms };
}

function median(values) {
  return [...values].sort((a, b) => a - b)[Math.floor(values.length / 2)];
}

const report = {
  cpu: cpus()[0].model, platform: process.platform, arch: process.arch,
  node: process.version, bun: run([bun, "--version"]).output,
  lumen: run([lumen, "--version"]).output,
  warmupMs, sampleMs, startupRuns, kernelRuns, cases: {},
};
const dir = mkdtempSync(join(tmpdir(), "lumen-aot-bench-"));
try {
  const commands = {};
  // Finish building every executable before timing any process.
  for (const [name, source] of Object.entries(workloads)) {
    const script = join(dir, name + ".mjs");
    writeFileSync(script, source + (name === "startup" ? "" : driver));
    const paths = [[node, script], [bun, script], null, [lumen, script]];
    const bytes = {};
    for (const [index, compiler, flags] of [[2, bun, []], [4, lumen, []], [5, lumen, ["--native"]]]) {
      const dest = join(dir, name + "-" + index + suffix);
      console.error("Building", name, engines[index]);
      run([compiler, "build", "--compile", ...flags, script, "--outfile", dest], 900000);
      paths[index] = [dest];
      bytes[engines[index]] = statSync(dest).size;
    }
    commands[name] = paths;
    report.cases[name] = { bytes, unit: name === "startup" ? "ms/launch" : "us/kernel", results: {} };
  }
  for (const [name, paths] of Object.entries(commands)) {
    const data = report.cases[name];
    const startup = name === "startup";
    const samples = paths.map(() => []);
    const iterations = paths.map(() => []);
    // Rotate order to spread machine load and clock changes across engines.
    for (let trial = startup ? -3 : 0; trial < (startup ? startupRuns : kernelRuns); trial++) {
      for (let k = 0; k < paths.length; k++) {
        const i = (k + trial + paths.length) % paths.length;
        const { output, ms } = run(paths[i], 30000, dir);
        const [checksum, time, count] = output.split(/\s+/);
        const value = startup ? ms : Number(time);
        data.checksum ??= startup ? "ready" : checksum;
        if (!checksum || checksum !== data.checksum || !(value > 0 && Number.isFinite(value))) {
          throw Error(`${engines[i]} ${name}: expected ${data.checksum}, got ${output}`);
        }
        if (trial >= 0) samples[i].push(value);
        if (!startup) iterations[i].push(Number(count));
      }
    }
    for (const [i, engine] of engines.entries()) {
      data.results[engine] = { median: median(samples[i]), samples: samples[i] };
      if (!startup) data.results[engine].iterations = iterations[i];
      console.error(name, engine, data.results[engine].median.toFixed(3), data.unit);
    }
  }
  console.log(JSON.stringify(report, null, 2));
} finally {
  rmSync(dir, { recursive: true, force: true });
}
