// Run the same parser and source files in each shell. Use a single Node
// installation as the input provider so comparisons need no npm install.
import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const engines = process.argv.slice(2);
if (!engines.length) {
  engines.push(fileURLToPath(new URL("../target/release/lumen", import.meta.url)));
}
const natives = process.binding("natives");
const acorn = natives["internal/deps/acorn/acorn/dist/acorn"];
const sources = ["path", "events", "querystring"].map((name) => natives[name]);
if (!acorn || sources.some((source) => !source)) {
  throw Error("Run this driver with a Node build containing bundled Acorn and core sources.");
}

// Parse and serialize a whole syntax tree. Separately, collect source
// locations and names of function declarations using RegExp captures.
// The scan is a text search, so it can also find examples in comments.
function workloads(parser, files) {
  function parse() {
    return files.map(function (source) {
      return JSON.stringify(parser.parse(source, { ecmaVersion: "latest" }));
    }).join("\n");
  }
  function scan() {
    var found = [];
    for (var j = 0; j < files.length; ++j) {
      var re = /\bfunction\s+([\w$]+)\s*\(/g;
      var match;
      while ((match = re.exec(files[j])) !== null) {
        found.push(j + ":" + match.index + ":" + match[1]);
      }
    }
    return found.join("\n");
  }
  // Normalize request logs for a route report. Build the corpus outside the
  // timer. Include malformed records, mixed line endings and non-ASCII paths.
  var records = [];
  var sections = ["orders", "café", "users", "検索", "images", "📦"];
  for (var r = 0; r < 256; ++r) {
    var path = "/api/" + sections[r % sections.length] + "/" + (1000 + r);
    if (r % 3) path += "/details?lang=en&page=" + r;
    var method = r % 5 ? "GET" : "POST";
    var status = r % 7 ? 200 : 404;
    records.push(r % 17 ? method + " " + path + " HTTP/1.1 " + status : "invalid record");
  }
  var log = records.join("\r\n") + "\nGET /health HTTP/2 204";
  function routes() {
    var lines = log.split(/\r?\n/);
    var request = /^([A-Z]+) ([^? ]+)(?:\?\S*)? HTTP\/[\d.]+ (\d{3})$/;
    var id = /\/\d+(?=\/|$)/g;
    var report = [];
    for (var j = 0; j < lines.length; ++j) {
      var match = request.exec(lines[j]);
      if (match) {
        report.push(match[3] + " " + match[1] + " " + match[2].replace(id, "/:id"));
      }
    }
    return report.join("\n");
  }
  function measure(fn, iterations) {
    var expected = fn();
    var samples = [];
    for (var sample = 0; sample < 3; ++sample) {
      var start = Date.now();
      for (var n = 0; n < iterations; ++n) {
        if (fn() !== expected) throw Error("Workload changed between iterations");
      }
      samples.push(Date.now() - start);
    }
    var hash = 0;
    for (var i = 0; i < expected.length; ++i) {
      hash = (Math.imul(31, hash) + expected.charCodeAt(i)) | 0;
    }
    return { iterations, samples, length: expected.length, hash };
  }
  console.log(JSON.stringify({
    acorn: parser.version,
    parse: measure(parse, 3),
    scan: measure(scan, 1000),
    routes: measure(routes, 100),
  }));
}

const dir = mkdtempSync(join(tmpdir(), "lumen-workloads-"));
try {
  const path = join(dir, "workloads.js");
  writeFileSync(path, `var exports = {}, module = { exports: exports };\n${acorn}\n(${workloads})(exports, ${JSON.stringify(sources)});\n`);
  const run = (engine) => JSON.parse(execFileSync(engine, [path], {
    encoding: "utf8", timeout: 120_000, stdio: ["ignore", "pipe", "inherit"],
  }));
  const reference = run(process.execPath);
  console.log("Host", process.version, "Acorn", reference.acorn, "times in ms");
  for (const engine of engines) {
    const result = run(engine);
    for (const name of ["parse", "scan", "routes"]) {
      const { hash, length } = result[name];
      if (hash !== reference[name].hash || length !== reference[name].length) {
        throw Error(`${engine} produced different ${name} output from Node`);
      }
    }
    console.log(engine, JSON.stringify(result));
  }
} finally {
  rmSync(dir, { recursive: true, force: true });
}
