// All formats feed the same graph. Edges store exact versions separately from
// requested ranges, since two parents can pin different versions of one range.
const fs = require("node:fs");
const path = require("node:path");
const sections = ["dependencies", "devDependencies"];
const native = "lumen.lock";
const pnpm = "pnpm-lock.yaml";
const bun = "bun.lock";
const json = value => JSON.stringify(value, null, 2) + "\n";
const empty = () => Object.create(null);
const check = (ok, message) => { if (!ok) throw Error(message); };

function selectLock(manifest) {
  const files = [[pnpm, "pnpm"], [bun, "bun"], ["npm-shrinkwrap.json", "npm"], ["package-lock.json", "npm"]];
  const preferred = (manifest.packageManager || "").split("@")[0];
  const available = files.filter(([file]) => fs.existsSync(file));
  const selected = available.find(([, manager]) => manager === preferred) || available[0];
  if (selected) return selected[0];
  check(!fs.existsSync("bun.lockb"), "convert binary bun.lockb to text bun.lock before installing");
  return native;
}

function readDocument(file) {
  let source = fs.readFileSync(file, "utf8");
  try {
    if (file === pnpm) return Bun.YAML.parse(source);
    if (file === bun) {
      // Skip quoted strings while stripping JSONC comments and trailing commas.
      source = source.replace(/"(?:[^"\\]|\\.)*"|\/\/[^\n]*|\/\*[\s\S]*?\*\//g,
        token => token.startsWith('"') ? token : " ");
      source = source.replace(/"(?:[^"\\]|\\.)*"|,(?=\s*[}\]])/g, token => token === "," ? "" : token);
    }
    return JSON.parse(source);
  } catch { throw Error("invalid " + file); }
}

// Quote keys and strings so YAML readers preserve scoped names and numeric ranges.
function writeYaml(map, pad = "") {
  let out = "";
  for (const [key, value] of Object.entries(map)) {
    out += pad + JSON.stringify(key) + ":";
    if (value && typeof value === "object" && !Array.isArray(value) && Object.keys(value).length) {
      out += "\n" + writeYaml(value, pad + "  ");
    } else out += " " + JSON.stringify(value) + "\n";
  }
  return out;
}

function requests(manifest) {
  const result = {};
  for (const section of sections) {
    const entries = manifest[section] ?? {};
    check(typeof entries === "object" && !Array.isArray(entries), "invalid " + section);
    result[section] = empty();
    for (const name of Object.keys(entries).sort()) {
      validateName(name);
      check(typeof entries[name] === "string", "invalid dependency " + name);
      result[section][name] = entries[name];
    }
  }
  return result;
}

function child(parent, name) {
  return (parent ? parent + "/" : "") + (file === bun ? "" : "node_modules/") + name;
}

function importLock(doc) {
  const graph = { roots: requests({}), pins: empty(), packages: empty() };
  if (!doc) return graph;
  if (file === native) {
    check(doc.roots && doc.pins && doc.packages, "invalid lumen.lock");
    doc.roots = requests(doc.roots);
    return doc;
  }
  const root = file === pnpm ? doc.importers?.["."] : file === bun ? doc.workspaces?.[""] : doc.packages?.[""];
  const supported = file === pnpm ? doc.lockfileVersion === "9.0" :
    file === bun ? [0, 1, 2].includes(doc.lockfileVersion) : [2, 3].includes(doc.lockfileVersion);
  check(supported && root, "unsupported version or missing root in " + file);
  const queue = [];
  function lookup(name, reference, parents) {
    validateName(name);
    if (file === pnpm) {
      const version = reference.split("(")[0];
      queue.push([name, version, [name + "@" + reference]]);
      return version;
    }
    for (let i = parents.length; i >= 0; i--) {
      const location = child(parents[i - 1], name);
      const record = doc.packages[location];
      if (!record) continue;
      if (file === bun) check(record[0].startsWith(name + "@"), "unsupported Bun package " + name);
      const version = file === bun ? record[0].slice(name.length + 1) : record.version;
      queue.push([name, version, parents.slice(0, i).concat([location])]);
      return version;
    }
    throw Error("missing locked package " + name);
  }
  for (const section of sections) {
    for (const name of Object.keys(root[section] || {}).sort()) {
      const entry = root[section][name];
      graph.roots[section][name] = file === pnpm ? entry.specifier : entry;
      graph.pins[name] = lookup(name, entry.version, []);
    }
  }
  const seen = new Set();
  for (let i = 0; i < queue.length; i++) {
    const [name, version, parents] = queue[i];
    const location = parents[parents.length - 1];
    if (seen.has(location)) continue;
    seen.add(location);
    const id = name + "@" + version;
    const record = doc.packages[file === pnpm ? id : location];
    const meta = file === pnpm ? doc.snapshots[location] : file === bun ? record[2] : record;
    check(record && meta, "incomplete lockfile for " + id);
    const integrity = file === pnpm ? record.resolution.integrity : file === bun ? record[3] : record.integrity;
    const url = file === pnpm ? record.resolution.tarball : file === bun ? record[1] : record.resolved;
    const tarball = url || base + name + "/-/" + name.split("/").pop() + "-" + version + ".tgz";
    const deps = empty();
    for (const [dep, ref] of Object.entries(meta.dependencies || {})) deps[dep] = lookup(dep, ref, parents);
    const pkg = { integrity, tarball, deps };
    check(!graph.packages[id] || json(graph.packages[id]) === json(pkg), "conflicting dependency contexts for " + id);
    graph.packages[id] = pkg;
    records[id] = record;
  }
  return graph;
}

// Populate direct dependencies first. Hoist transitive packages where possible,
// nesting conflicts below the consumer that needs a different version.
function placement(graph) {
  const slots = new Map();
  const queue = Object.entries(graph.pins).map(([name, version]) => [name, version, []]);
  for (let i = 0; i < queue.length; i++) {
    const [name, version, parents] = queue[i];
    const id = name + "@" + version;
    let location = child("", name);
    for (let j = parents.length; j >= 0; j--) {
      const existing = slots.get(child(parents[j - 1], name));
      if (!existing) continue;
      location = existing === id ? "" : child(parents[parents.length - 1], name);
      break;
    }
    if (!location) continue;
    check(parents.length < 128, "dependency nesting too deep");
    slots.set(location, id);
    const next = location === child("", name) ? [location] : parents.concat([location]);
    for (const [dep, pin] of Object.entries(graph.packages[id].deps)) queue.push([dep, pin, next]);
  }
  return slots;
}

function productionIds(graph) {
  const production = new Set();
  const queue = Object.keys(graph.roots.dependencies).map(name => name + "@" + graph.pins[name]);
  while (queue.length) {
    const id = queue.pop();
    if (production.has(id)) continue;
    production.add(id);
    for (const [dep, pin] of Object.entries(graph.packages[id].deps)) queue.push(dep + "@" + pin);
  }
  return production;
}

function encodeLock(doc, graph) {
  if (file === native) return json(graph);
  const npm = file !== pnpm && file !== bun;
  const root = file === pnpm ? doc.importers["."] : file === bun ? doc.workspaces[""] : doc.packages[""];
  check(Object.keys(doc.packages || {}).length === Object.keys(records).length + (npm ? 1 : 0),
    "cannot safely rewrite " + file + " with extra packages or workspaces");
  if (!npm) check(Object.keys(file === pnpm ? doc.importers : doc.workspaces).length === 1, "cannot rewrite workspaces");
  for (const section of sections) {
    delete root[section];
    for (const [name, specifier] of Object.entries(graph.roots[section])) {
      if (!root[section]) root[section] = empty();
      root[section][name] = file === pnpm ? { specifier, version: graph.pins[name] } : specifier;
    }
  }
  doc.packages = empty();
  if (file === pnpm) {
    const previous = doc.snapshots || {};
    check(Object.keys(previous).every(id => records[id]), "cannot safely rewrite pnpm peer snapshots");
    doc.snapshots = empty();
    for (const [id, pkg] of Object.entries(graph.packages)) {
      doc.packages[id] = records[id] || { resolution: { integrity: pkg.integrity, tarball: pkg.tarball } };
      const snapshot = previous[id] || {};
      if (Object.keys(pkg.deps).length) snapshot.dependencies = pkg.deps;
      doc.snapshots[id] = snapshot;
    }
    return writeYaml(doc);
  }
  const production = productionIds(graph);
  if (npm) {
    doc.packages[""] = root;
    if (doc.lockfileVersion === 2) doc.dependencies = empty();
  }
  for (const [location, id] of placement(graph)) {
    const pkg = graph.packages[id];
    const metadata = pkg.ranges && Object.keys(pkg.ranges).length ? { dependencies: pkg.ranges } : {};
    if (file === bun) {
      doc.packages[location] = records[id] || [id, pkg.tarball, metadata, pkg.integrity];
      continue;
    }
    const entry = records[id] || {version: id.slice(id.lastIndexOf("@") + 1), resolved: pkg.tarball, integrity: pkg.integrity, ...metadata};
    if (production.has(id)) delete entry.dev;
    else entry.dev = true;
    doc.packages[location] = entry;
    if (doc.lockfileVersion === 2) {
      const parts = location.slice("node_modules/".length).split("/node_modules/");
      const leaf = parts.pop();
      let tree = doc.dependencies;
      for (const part of parts) {
        if (!tree[part].dependencies) tree[part].dependencies = empty();
        tree = tree[part].dependencies;
      }
      tree[leaf] = {version: entry.version, resolved: entry.resolved, integrity: entry.integrity, dev: entry.dev, requires: entry.dependencies};
    }
  }
  return json(doc);
}
