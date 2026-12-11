// Run the same combined script as ahaoboy/js-engine-benchmark. Its fork and
// scoring driver differ from the Mozilla files used by run-v8bench.sh.
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const revision = "1478218bdbfb0a2a01177b850f1c05a12637d14d";
const checkout = process.env.JS_ENGINE_BENCHMARK_DIR;
const engines = process.argv.slice(2);
if (!engines.length) {
  engines.push(fileURLToPath(new URL("../target/release/lumen", import.meta.url)));
}

async function source(name) {
  if (checkout) return readFileSync(join(checkout, "v8-v7", name), "utf8");
  const url = `https://raw.githubusercontent.com/ahaoboy/js-engine-benchmark/${revision}/v8-v7/${name}`;
  const result = await fetch(url);
  if (!result.ok) throw new Error(`${url} returned ${result.status}`);
  return result.text();
}

const driver = await source("run.js");
const loads = [...driver.matchAll(/load\('([\w-]+\.js)'\);/g)];
if (loads.length !== 9) throw new Error("Expected base.js and eight workloads");
const files = await Promise.all(loads.map(([, name]) => source(name)));
let script = driver;
for (const [i, [statement]] of loads.entries()) {
  script = script.replace(statement, files[i]);
}

const dir = mkdtempSync(join(tmpdir(), "lumen-js-engine-"));
try {
  const path = join(dir, "run.js");
  writeFileSync(path, script);
  console.log("js-engine-benchmark", checkout || revision);
  for (const engine of engines) {
    console.log(engine);
    const run = spawnSync(engine, [path], {
      encoding: "utf8",
      timeout: 900_000,
      killSignal: "SIGKILL",
      stdio: ["ignore", "pipe", "inherit"],
    });
    process.stdout.write(run.stdout ?? "");
    if (run.error) throw run.error;
    if (run.status !== 0 || !/^Score: [\d.]+\s*$/m.test(run.stdout)) {
      console.error("Benchmark did not complete successfully", run.signal ?? run.status);
      process.exitCode = 1;
    }
  }
} finally {
  rmSync(dir, { recursive: true, force: true });
}
