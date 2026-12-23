// Run with Node, Deno 2.5.6 and a built Lumen CLI. No network access required.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdirSync, symlinkSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const deno = process.env.DENO || "deno";
const lumen = resolve(process.env.LUMEN || "target/debug/lumen-cli");
const dir = mkdtempSync(join(tmpdir(), "deno-compat-"));
const run = (bin, ...args) => execFileSync(bin, args, {
  cwd: dir, timeout: 15000, encoding: "utf8", maxBuffer: 4 << 20,
  env: { ...process.env, LUMEN_COMPAT_TEST: "fixture" },
}).trim();

// Parse the pinned release's public namespace blocks, including type-only names.
// Keep nested namespaces qualified and merge overloads into a single entry.
function declarations(source) {
  const entries = new Map();
  for (const block of source.split(/^declare namespace Deno \{/m).slice(1)) {
    let prefix = "", experimental = false;
    for (const line of block.split(/^\}/m, 1)[0].split("\n")) {
      if (/^  \/\*\*/.test(line)) experimental = false;
      if (/^   \* .*(@experimental|UNSTABLE)/.test(line)) experimental = true;
      const match = /^(  |    )export (\w+) (\w+)/.exec(line);
      if (!match) continue;
      const [, indent, kind, name] = match;
      if (indent.length === 2) prefix = "";
      else if (!prefix) continue;
      const key = prefix + name;
      const typeOnly = kind === "interface" || kind === "type";
      const previous = entries.get(key);
      entries.set(key, {
        experimental: experimental && (previous?.experimental ?? true),
        typeOnly: typeOnly && (previous?.typeOnly ?? true),
      });
      if (kind === "namespace") prefix = name + ".";
    }
  }
  return entries;
}

const probe = `
  const names = typeof Deno === "undefined" ? [] : Object.getOwnPropertyNames(Deno).sort();
  const result = [typeof Deno, "Deno" in globalThis, typeof globalThis.Lumen?.serve, typeof fetch, names];
`;
const report = probe + "console.log(JSON.stringify(result))";
const failures = `
  function check(fn) {
    try { return fn(); } catch (error) { return error.name; }
  }
  console.log(JSON.stringify([
    check(() => Deno.env.get("LUMEN_COMPAT_TEST")),
    check(() => Deno.readTextFileSync("absent.txt")),
    check(() => Deno.readTextFileSync("fixture.txt")),
  ]));
`;

try {
  assert.match(run(deno, "--version"), /^deno 2\.5\.6\b/);
  for (const ext of ["cjs", "mjs"]) writeFileSync(join(dir, "probe." + ext), report);
  writeFileSync(join(dir, "worker.mjs"), probe + "postMessage(result)");
  writeFileSync(join(dir, "main.mjs"), `
    const w = new Worker(new URL("./worker.mjs", import.meta.url), {type:"module"});
    w.onmessage = e => { console.log(JSON.stringify(e.data)); w.terminate(); };
  `);
  writeFileSync(join(dir, "errors.mjs"), failures);
  writeFileSync(join(dir, "fixture.txt"), "contents");
  const contexts = new Map();
  for (const file of ["probe.cjs", "probe.mjs", "eval", "main.mjs"]) {
    const reference = JSON.parse(run(deno, ...(file === "eval" ? ["eval", report] :
      ["run", "--no-prompt", "--allow-read=.", file])));
    const actual = JSON.parse(run(lumen, ...(file === "eval" ? ["-e", report] : [file])));
    assert.deepEqual(reference.slice(0, 4), ["object", true, "undefined", "function"], file);
    assert.deepEqual(actual.slice(0, 4), ["object", true, "function", "function"], file);
    for (const name of ["args", "version", "build", "env", "readTextFile", "readTextFileSync"]) {
      assert(actual[4].includes(name), file + " missing Deno." + name);
    }
    contexts.set(file, reference[4]);
  }
  const meta = "[Deno.args, Deno.version, Deno.build]";
  const print = "console.log(JSON.stringify(" + meta + "))";
  for (const ext of ["cjs", "mjs"]) writeFileSync(join(dir, "probe." + ext), print);
  writeFileSync(join(dir, "worker.mjs"), "postMessage(" + meta + ")");
  for (const file of ["probe.cjs", "probe.mjs", "eval", "main.mjs"]) {
    const args = file === "eval" ? ["a b", "--", "--flag"] : ["a b", "--flag"];
    const reference = JSON.parse(run(deno, ...(file === "eval" ? ["eval", print] :
      ["run", "--no-prompt", "--allow-read=.", file]), ...args));
    const actual = JSON.parse(run(lumen, ...(file === "eval" ? ["-e", print] : [file]), ...args));
    assert.deepEqual(actual[0], reference[0], file);
    assert.equal(actual[1].deno, reference[1].deno);
    assert.match(actual[1].lumen, /^\d+\./);
    assert(!("v8" in actual[1]) && !("typescript" in actual[1]));
    assert.deepEqual(actual[2], reference[2], file);
  }
  assert.deepEqual(JSON.parse(run(deno, "run", "--no-prompt", "errors.mjs")),
    ["NotCapable", "NotCapable", "NotCapable"]);
  assert.deepEqual(JSON.parse(run(deno, "run", "--no-prompt", "--allow-read=.",
    "--allow-env=LUMEN_COMPAT_TEST", "errors.mjs")), ["fixture", "NotFound", "contents"]);

  assert.deepEqual(JSON.parse(run(lumen, "errors.mjs")),
    ["NotCapable", "NotCapable", "NotCapable"]);
  mkdirSync(join(dir, "allowed"));
  writeFileSync(join(dir, "allowed/file.txt"), "inside");
  const access = `
    async function check(fn) {
      try { return await fn(); } catch (error) {
        return error instanceof Deno.errors[error.name] ? error.name : "wrong error";
      }
    }
    const values = await Promise.all([
      check(() => Deno.env.get("LUMEN_COMPAT_TEST")),
      check(() => Deno.env.get("PATH")),
      check(() => Deno.readTextFileSync("allowed/file.txt")),
      check(() => Deno.readTextFile("allowed/file.txt")),
      check(() => Deno.readTextFile("allowed/missing")),
      check(() => Deno.readTextFileSync("allowed/../fixture.txt")),
      check(() => Deno.readTextFile("fixture.txt")),
    ]);
  `;
  writeFileSync(join(dir, "access.mjs"), access + "console.log(JSON.stringify(values))");
  writeFileSync(join(dir, "worker.mjs"), access + "postMessage(values)");
  for (const file of ["access.mjs", "main.mjs"]) {
    for (const granted of [false, true]) {
      const grants = granted ? ["--allow-read=worker.mjs,allowed", "--allow-env=LUMEN_COMPAT_TEST"] :
        ["--allow-read=worker.mjs"];
      const expected = JSON.parse(run(deno, "run", "--no-prompt", ...grants, file));
      assert.deepEqual(JSON.parse(run(lumen, ...grants, file)), expected, file);
    }
  }
  if (process.platform !== "win32") {
    symlinkSync("../fixture.txt", join(dir, "allowed/link"));
    assert.equal(run(lumen, "--allow-read=allowed", "-e",
      'try { Deno.readTextFileSync("allowed/link") } catch (e) { console.log(e.name) }'), "NotCapable");
  }

  const inventory = declarations(run(deno, "types"));
  assert(inventory.has("errors.NotFound") && inventory.has("readTextFile") && inventory.has("openKv"));
  const main = contexts.get("probe.mjs");
  const worker = contexts.get("main.mjs");
  const groups = new Map();
  for (const name of [...new Set([...inventory.keys(), ...main, ...worker])].sort()) {
    const entry = inventory.get(name);
    const category = !entry ? "Runtime only" : entry.experimental ? "Experimental" : "Unmarked";
    const availability = entry?.typeOnly ? "type" : name.includes(".") ? "nested declaration" :
      [main.includes(name) && "main", worker.includes(name) && "worker"].filter(Boolean).join(" + ") || "declaration only";
    const key = category + " | " + availability;
    if (!groups.has(key)) groups.set(key, []);
    groups.get(key).push(name);
  }
  const rows = [...groups].sort().map(([key, names]) =>
    "| " + key + " | " + names.map(n => "`" + n + "`").join(", ") + " |");
  const path = new URL("../docs/deno-inventory.md", import.meta.url);
  const output = [
    "# Deno 2.5.6 namespace inventory", "",
    "Generated by [deno-compat.mjs](../scripts/deno-compat.mjs). See [scope and status](deno-compat.md).",
    "", "Availability is for Deno. See the compatibility guide for Lumen coverage.", "",
    "| Deno annotation | Deno availability | Symbols |", "| --- | --- | --- |", ...rows, "",
  ].join("\n");
  if (process.argv.includes("--write")) writeFileSync(path, output);
  else assert.equal(readFileSync(path, "utf8"), output, "Deno inventory changed");
  console.log("Deno comparisons passed for CJS, ESM, eval, workers and permissions.");
} finally {
  rmSync(dir, { recursive: true, force: true });
}
