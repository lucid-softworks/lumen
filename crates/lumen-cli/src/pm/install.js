const argv = process.argv.slice(1);
while (argv[0]?.startsWith("--tier")) argv.shift();
const command = argv.shift();
const install = command === "install" || command === "i";
const add = command === "add";
let offline = false;
let frozen = false;
let dev = false;
const names = [];
for (const arg of argv) {
  if (arg === "--offline") offline = true;
  else if (install && arg === "--frozen-lockfile") frozen = true;
  else if (add && (arg === "-D" || arg === "--save-dev")) dev = true;
  else if (arg.startsWith("-") || install) throw Error("unexpected argument " + arg);
  else names.push(arg);
}
check(install || names.length, "expected a package name");
const base = (process.env.LUMEN_REGISTRY || "https://registry.npmjs.org").replace(/\/+$/, "") + "/";
check(base.startsWith("https://") || /^http:\/\/127\.0\.0\.1:\d+\//.test(base), "expected HTTPS or loopback registry");
const manifest = add && !fs.existsSync("package.json") ? {} : readDocument("package.json");
check(manifest && typeof manifest === "object" && !Array.isArray(manifest), "invalid package.json");
const file = selectLock(manifest);
const exists = fs.existsSync(file);
check(!frozen || exists, "missing " + file);
const doc = exists ? readDocument(file) : null;
check(!exists || (doc && typeof doc === "object"), "invalid " + file);
const records = empty();
const old = importLock(doc);
const metadata = new Map();

function validateName(name) {
  const parts = name.startsWith("@") ? name.slice(1).split("/") : [name];
  check(parts.length === (name.startsWith("@") ? 2 : 1) &&
    parts.every(s => /^[a-zA-Z0-9_-][a-zA-Z0-9_.-]*$/.test(s) && s.toLowerCase() !== "node_modules" && s !== "__proto__"),
    "invalid package name " + name);
}

function selectVersion(name, range) {
  check(!offline, "offline cache miss for " + name);
  if (!metadata.has(name)) metadata.set(name, JSON.parse(registryMetadata(base + name.replace("/", "%2f"))));
  const data = metadata.get(name);
  let best = data["dist-tags"]?.[range];
  if (!best) {
    check(typeof range === "string" && range.split(/\s*\|\|\s*/).every(group =>
      group.trim().split(/\s+/).every(part => part === "-" || /^(?:[<>~=^]+)?v?(?:[0-9xX*]+\.){0,2}[0-9xX*]+(?:[+-][a-zA-Z0-9.+-]+)?$/.test(part))),
      "unsupported version range or unknown tag for " + name + ": " + range);
    for (const version of Object.keys(data.versions)) {
      if (Bun.semver.satisfies(version, range) && (!best || Bun.semver.order(version, best) > 0)) best = version;
    }
  }
  check(typeof best === "string" && data.versions[best], "no matching version for " + name + "@" + range);
  return best;
}

const roots = requests(manifest);
const fresh = new Map();
for (const arg of names) {
  const split = arg.lastIndexOf("@");
  const name = split > 0 ? arg.slice(0, split) : arg;
  validateName(name);
  const present = sections.some(key => Object.hasOwn(roots[key], name));
  for (const key of sections) delete roots[key][name];
  if (add) {
    if (split <= 0) fresh.set(name, selectVersion(name, "latest"));
    else fresh.delete(name);
    const spec = split > 0 ? arg.slice(split + 1) : "^" + fresh.get(name);
    check(spec, "empty version for " + name);
    roots[dev ? "devDependencies" : "dependencies"][name] = spec;
  } else check(present && split <= 0, "not a direct dependency: " + arg);
}
if (!install) {
  for (const key of sections) {
    if (Object.keys(roots[key]).length || manifest[key]) manifest[key] = roots[key];
  }
}
const graph = { roots: requests(manifest), pins: empty(), packages: empty() };
const changed = json(graph.roots) !== json(old.roots);
check(!frozen || !changed, "package.json differs from " + file);
const pending = [];
for (const key of sections) {
  for (const [name, range] of Object.entries(graph.roots[key])) {
    check(!graph.pins[name], "duplicate dependency " + name);
    const same = sections.some(k => old.roots[k][name] === range);
    const pin = fresh.get(name) || (same && old.pins[name]);
    check(!frozen || pin, "missing resolution for " + name);
    graph.pins[name] = pin || selectVersion(name, range);
    pending.push([name, graph.pins[name]]);
  }
}
while (pending.length) {
  const [name, version] = pending.pop();
  validateName(name);
  check(typeof version === "string" && /^\d+\.\d+\.\d+([+-][0-9A-Za-z.+-]+)?$/.test(version), "invalid version for " + name);
  const id = name + "@" + version;
  if (graph.packages[id]) continue;
  let pkg = old.packages[id];
  if (!pkg) {
    check(!frozen && metadata.has(name), "incomplete lockfile for " + id);
    const data = metadata.get(name).versions[version];
    pkg = {integrity: data.dist.integrity, tarball: data.dist.tarball, ranges: data.dependencies || {}, deps: empty()};
    for (const [dep, range] of Object.entries(pkg.ranges)) {
      validateName(dep);
      pkg.deps[dep] = selectVersion(dep, range);
    }
  }
  check(typeof pkg.tarball === "string" && pkg.tarball.startsWith(base), "tarball outside configured registry for " + id);
  graph.packages[id] = pkg;
  for (const edge of Object.entries(pkg.deps)) pending.push(edge);
}

function mkdir(dir) { fs.mkdirSync(dir, {recursive:true}); }
function links(modules, deps, prefix) {
  for (const [name, pin] of Object.entries(deps)) {
    const dest = path.join(modules, name);
    mkdir(path.dirname(dest));
    const id = (name + "@" + pin).replace("/", "+");
    const target = path.join(name.startsWith("@") ? ".." : ".", prefix, id, "node_modules", name);
    fs.symlinkSync(target, dest, "dir");
  }
}

// Swap only once every file and link is ready. Undo renames on failure.
function replace(stage, entries) {
  const moves = [];
  function move(from, to) {
    fs.renameSync(from, to);
    moves.push([from, to]);
  }
  try {
    for (const name of entries) {
      if (fs.existsSync(name)) move(name, path.join(stage, "old-" + name));
      move(path.join(stage, name), name);
    }
  } catch (error) {
    while (moves.length) {
      const [from, to] = moves.pop();
      fs.renameSync(to, from);
    }
    throw error;
  }
}

const modules = "node_modules";
if (fs.existsSync(modules)) {
  check(fs.lstatSync(modules).isDirectory() &&
    (fs.existsSync("node_modules/.lumen/installed") || !fs.readdirSync(modules).length),
    "unmanaged node_modules. Move it aside before installing");
}
const stage = fs.mkdtempSync(".lumen-");
try {
  const entries = [modules];
  if (!frozen && (!install || changed || file === native)) {
    fs.writeFileSync(path.join(stage, file), encodeLock(doc, graph));
    entries.push(file);
  }
  if (!install) {
    fs.writeFileSync(path.join(stage, "package.json"), json(manifest));
    entries.push("package.json");
  }
  const tree = path.join(stage, modules);
  const virtual = path.join(tree, ".lumen");
  mkdir(virtual);
  for (const [id, pkg] of Object.entries(graph.packages)) {
    const name = id.slice(0, id.lastIndexOf("@"));
    const local = path.join(virtual, id.replace("/", "+"), modules);
    installArchive(pkg.tarball, pkg.integrity, path.join(local, name), offline);
    links(local, pkg.deps, "../..");
  }
  links(tree, graph.pins, ".lumen");
  fs.writeFileSync(path.join(virtual, "installed"), "v1\n");
  replace(stage, entries);
} finally {
  fs.rmSync(stage, {recursive:true, force:true});
}
console.log("Installed " + Object.keys(graph.packages).length + " packages");
