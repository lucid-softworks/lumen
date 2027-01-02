// CommonJS require() with node_modules resolution and the module wrapper.
//
// Resolution follows Node's algorithm (the practical core of it): core modules, then
// relative/absolute via LOAD_AS_FILE + LOAD_AS_DIRECTORY, then the node_modules walk.
// package.json "main" and a subset of "exports" are honored. The module body runs inside a
// wrapper with a file-specific lexical referrer for dynamic imports.

const path = __builtins.get("path");
const CORE = new Set([...__builtins.keys()].filter(__allowsBuiltin));
const cache = new Map(); // resolved filename -> module
const objectModules = new WeakSet();

const EXTENSIONS = [".js", ".json", ".cjs", ".ts", ".cts", ".node"];

function checkedBuiltinName(spec) {
  const name = spec.startsWith("node:") ? spec.slice(5) : spec;
  if (!__allowsBuiltin(name) && (__builtins.has(name) || spec.startsWith("node:"))) {
    throw Object.assign(new Error("Builtin disabled: " + spec), { code: "MODULE_NOT_FOUND" });
  }
  return name;
}

function isCoreSpecifier(spec) {
  if (spec === "sqlite") return null;
  const bare = checkedBuiltinName(spec);
  return CORE.has(bare) ? bare : null;
}

function readIfFile(p) {
  return __node.isFile(p) ? p : null;
}

// LOAD_AS_FILE: exact, then with each known extension.
function loadAsFile(p) {
  if (readIfFile(p)) return p;
  for (const ext of EXTENSIONS) if (readIfFile(p + ext)) return p + ext;
  return null;
}

// Resolve nested require conditions before legacy package entry points.
function resolveExports(target, select = value => typeof value === "string" ? value : undefined, conditions) {
  if (target === null) return null;
  if (typeof target !== "object") return select(target);
  if (Array.isArray(target)) {
    if (!target.length) return null;
    let last;
    for (const choice of target) {
      try {
        const entry = resolveExports(choice, select, conditions);
        if (entry != null) return entry;
        if (entry === null) last = null;
      } catch (error) {
        if (error.code !== "ERR_INVALID_PACKAGE_TARGET") throw error;
        last = error;
      }
    }
    if (last) throw last;
    return last;
  }
  for (const key of Object.keys(target)) {
    if (![".", "require", "node", "module-sync", "default"].includes(key) && !conditions?.includes(key)) continue;
    const entry = resolveExports(target[key], select, conditions);
    if (entry !== undefined) return entry;
  }
  return undefined;
}

function loadAsDirectory(dir, useExports = true) {
  const pkgPath = path.join(dir, "package.json");
  if (__node.isFile(pkgPath)) {
    let pkg;
    try {
      pkg = JSON.parse(__node.readText(pkgPath));
    } catch (e) {
      throw new Error(`invalid package.json in ${dir}: ${e.message}`);
    }
    const fromExports = useExports && pkg.exports ? resolveExports(pkg.exports) : null;
    const entry = fromExports || pkg.main;
    if (entry) {
      const target = path.resolve(dir, entry);
      const found = loadAsFile(target) || loadAsFile(path.join(target, "index"));
      if (found) return found;
    }
  }
  return loadAsFile(path.join(dir, "index"));
}

// Check complete path segments before selecting a target. Decoding here is only
// for recognizing reserved names; the original target is still used for lookup.
const PACKAGE_EXPORT_DOT_SEGMENT = /^(?:\.|%2e){1,2}$/i;

const decodePackageSegment = decodeURIComponent;

function invalidPackageExportSegment(segment) {
  if (PACKAGE_EXPORT_DOT_SEGMENT.test(segment) || segment.toLowerCase() === "node_modules") {
    return true;
  }
  if (!segment.includes("%")) return false;
  try {
    return decodePackageSegment(segment).toLowerCase() === "node_modules";
  } catch {
    // Leave malformed escapes to the existing URL-to-path conversion step.
    return false;
  }
}

// An exact key wins; for patterns Node prefers the longest prefix, then the longest key.
function packageExport(map, key, manifest, conditions, imports = false) {
  // Select a valid target before probing the filesystem: a missing file is not a fallback.
  function select(target, capture) {
    return resolveExports(target, value => {
      const entry = typeof value === "string" &&
        (capture === undefined ? value : value.replaceAll("*", () => capture));
      // Package imports can point to an installed package as well as a local file.
      if (imports && entry && !entry.startsWith("./") && !/^[.#/\\]/.test(entry) &&
          !entry.includes(":") && !entry.includes("\\") &&
          !entry.split("/").some(invalidPackageExportSegment)) return entry;
      if (!entry || !entry.startsWith("./") ||
          entry.slice(2).split(/[\/\\]/).some(invalidPackageExportSegment)) {
        throw Object.assign(new Error(`Invalid package export target in ${manifest}`),
          { code: "ERR_INVALID_PACKAGE_TARGET" });
      }
      return entry;
    }, conditions);
  }
  if (!imports && (typeof map === "string" || Array.isArray(map) ||
      !Object.keys(map).some(k => k.startsWith(".")))) {
    return key === "." ? select(map) : null;
  }
  if (Object.hasOwn(map, key)) return select(map[key]);
  let best, capture;
  for (const pattern of Object.keys(map)) {
    const star = pattern.indexOf("*");
    if (star < 0 || star !== pattern.lastIndexOf("*")) continue;
    const end = pattern.slice(star + 1);
    if (key.length < pattern.length || !key.startsWith(pattern.slice(0, star)) ||
        !key.endsWith(end)) continue;
    if (best && (best.indexOf("*") > star ||
        (best.indexOf("*") === star && best.length >= pattern.length))) continue;
    best = pattern;
    capture = key.slice(star, key.length - end.length);
  }
  return best && select(map[best], capture);
}

function packageExportFilename(root, entry, manifest) {
  const base = new URL(pathToFileUrl(path.resolve(root) + path.sep));
  const url = new URL(entry, base);
  const invalid = () => Object.assign(new Error(`Invalid package export path in ${manifest}`),
    { code: "ERR_INVALID_MODULE_SPECIFIER" });
  if (url.protocol !== base.protocol || url.host !== base.host ||
      !url.pathname.startsWith(base.pathname) ||
      /%(?:2f|5c)/i.test(url.pathname.slice(base.pathname.length))) {
    throw invalid();
  }
  // Convert only the pathname; query and fragment are not part of the filename.
  const basePath = fileUrlToPath("file://" + base.pathname);
  const targetPath = fileUrlToPath("file://" + url.pathname);
  if (!targetPath.startsWith(basePath)) throw invalid();
  const relative = targetPath.slice(basePath.length);
  if (relative.split("/").some(part => part === "." || part === ".." ||
      part.toLowerCase() === "node_modules" || part.includes("\0") ||
      (path.sep === "\\" && (/[<>:"|?*]/.test(part) || /[ .]$/.test(part))))) {
    throw invalid();
  }
  return path.join(root, relative);
}

// Share package exports and legacy file/directory resolution between local and global roots.
function loadNodeModules(name, start, conditions, paths) {
  const parts = name.split("/");
  const pkg = parts.splice(0, name.startsWith("@") ? 2 : 1).join("/");
  const key = parts.length ? "./" + parts.join("/") : ".";
  function exportedFile(root, manifest, map) {
    const entry = packageExport(map, key, manifest, conditions);
    if (!entry) {
      throw Object.assign(new Error("Package subpath '" + key + "' is not exported by " + manifest),
        { code: "ERR_PACKAGE_PATH_NOT_EXPORTED" });
    }
    const target = /[%?#]/.test(entry)
      ? packageExportFilename(root, entry, manifest)
      : path.join(root, entry);
    if (readIfFile(target)) return target;
    throw Object.assign(new Error("Cannot find module '" + target + "'"), { code: "MODULE_NOT_FOUND" });
  }
  function inRoot(base) {
    const root = path.join(base, pkg);
    const manifest = path.join(root, "package.json");
    if (__node.isFile(manifest)) {
      const map = JSON.parse(__node.readText(manifest)).exports;
      if (map != null) return exportedFile(root, manifest, map);
    }
    const candidate = path.join(base, name);
    return loadAsFile(candidate) || loadAsDirectory(candidate);
  }
  const scope = nearestPackageScope(start);
  if (scope && scope.config.name === pkg && scope.config.exports != null) {
    return exportedFile(scope.root, scope.manifest, scope.config.exports);
  }
  const roots = paths === undefined ? nodeModulePaths(start) : new Set(paths.flatMap(nodeModulePaths));
  for (const base of roots) {
    const found = inRoot(base);
    if (found) return found;
  }
  if (paths?.length === 0) return null;
  for (const base of globalModulePaths()) {
    const found = inRoot(base);
    if (found) return found;
  }
  return null;
}

function resolvePackageImport(specifier, fromDir, conditions) {
  const scope = nearestPackageScope(fromDir);
  const map = scope?.config.imports;
  const entry = map && typeof map === "object" && !Array.isArray(map) &&
    packageExport(map, specifier, scope.manifest, conditions, true);
  if (!entry) {
    throw Object.assign(new Error("Package import '" + specifier + "' is not defined"),
      {code: "ERR_PACKAGE_IMPORT_NOT_DEFINED"});
  }
  if (!entry.startsWith("./")) return defaultResolveFilename(entry, scope.root, conditions);
  const target = packageExportFilename(scope.root, entry, scope.manifest);
  if (readIfFile(target)) return __node.canonicalPath(target);
  throw Object.assign(new Error("Cannot find module '" + target + "'"), {code: "MODULE_NOT_FOUND"});
}

let bundledPaths;
let bundledBodies;

function defaultResolveFilename(specifier, fromDir, conditions = workerConditions, paths) {
  if (paths !== undefined && (!Array.isArray(paths) || paths.some(dir => typeof dir !== "string"))) {
    throw Object.assign(new TypeError("options.paths must be an array of strings"), {code: "ERR_INVALID_ARG_TYPE"});
  }
  const bundled = paths === undefined && bundledPaths?.get(fromDir)?.get(specifier);
  if (bundled) return bundled;
  const core = isCoreSpecifier(specifier);
  if (core) return "node:" + core;
  return resolveNonCore(specifier, fromDir, conditions, paths);
}

// Normalizing a directory request loses its trailing separator. Do not let
// extension probing pick a sibling file, or package exports override main.
function isDirectoryRequest(specifier) {
  return specifier === "." || specifier === "./" || specifier === ".." || specifier === "../";
}

function resolveNonCore(specifier, fromDir, conditions, paths) {
  const directory = isDirectoryRequest(specifier);
  if (directory || specifier.startsWith("./") || specifier.startsWith("../") || path.isAbsolute(specifier)) {
    for (const dir of paths ?? [fromDir]) {
      const base = path.resolve(dir, specifier);
      const found = directory ? loadAsDirectory(base, false) : loadAsFile(base) || loadAsDirectory(base);
      if (found) return __node.canonicalPath(found);
    }
    const e = new Error(`Cannot find module '${specifier}' from '${fromDir}'`);
    e.code = "MODULE_NOT_FOUND";
    throw e;
  }
  if (specifier.startsWith("#")) return resolvePackageImport(specifier, fromDir, conditions);
  const found = loadNodeModules(specifier, fromDir, conditions, paths);
  if (found) return __node.canonicalPath(found);
  const e = new Error(`Cannot find module '${specifier}'`);
  e.code = "MODULE_NOT_FOUND";
  throw e;
}

// --- registerHooks (Node's sync module customization hooks) -------------------------------------
// module.registerHooks({ resolve, load }) chains user hooks onto require()'s resolve and load
// steps, LIFO like Node's (the most recently registered hook runs first; nextResolve/nextLoad
// walks toward the default). Hooks speak URLs — file:// for files, node: for builtins — so the
// default steps translate to/from the path-based machinery above. Dynamic
// imports share the synchronous hooks. Static imports use the native loader.
const __registeredHooks = []; // registration order; chains are built newest-outermost

// Minimal path <-> file URL translation (symmetric; percent-encodes only what breaks a URL).
function pathToFileUrl(p) {
  let s = String(p).replace(/\\/g, "/");
  if (!s.startsWith("/")) s = "/" + s; // win32 drive form C:/x -> /C:/x
  return "file://" + s.replace(/%/g, "%25").replace(/#/g, "%23").replace(/\?/g, "%3F").replace(/ /g, "%20");
}
function fileUrlToPath(u) {
  let p = String(u).slice("file://".length);
  const q = p.indexOf("?");
  if (q >= 0) p = p.slice(0, q); // a search suffix is legal in a loader URL; the file is the path
  p = p.replace(/^\/([A-Za-z]:)/, "$1");
  return decodeURIComponent(p);
}
// The worker bootstrap runs once per realm before its entry point. Snapshot
// conditions independently of later changes to the public process.execArgv.
const workerConditions = [];
function setWorkerConditions(args) {
  for (let i = 0; i < args.length; i++) {
    const arg = args[i];
    if (arg === "--conditions" || arg === "-C") {
      if (i + 1 < args.length) workerConditions.push(args[++i]);
    } else if (arg.startsWith("--conditions=") || arg.startsWith("-C=")) {
      workerConditions.push(arg.slice(arg.indexOf("=") + 1));
    }
  }
}
function hookConditions() {
  return ["require", "node", "default", ...workerConditions];
}

// Compose the registered hooks of one kind around `defaultStep`, newest hook outermost. Each
// hook must either call next() or return { shortCircuit: true }, exactly as Node enforces.
function chainHooks(kind, defaultStep) {
  let next = defaultStep;
  for (const reg of __registeredHooks) { // oldest first, so the newest ends up outermost
    const fn = reg[kind];
    if (!fn) continue;
    const inner = next;
    next = (arg0, context) => {
      let calledNext = false;
      const nextHook = (a, c) => {
        calledNext = true;
        return inner(a === undefined ? arg0 : a, c === undefined ? context : c);
      };
      const result = fn(arg0, context, nextHook);
      if (!result || typeof result !== "object") {
        const e = new TypeError(`The "${kind}" hook must return an object`);
        e.code = "ERR_INVALID_RETURN_VALUE";
        throw e;
      }
      if (!calledNext && !result.shortCircuit) {
        const e = new TypeError(
          `Expected true to be returned for the "shortCircuit" from the "${kind}" hook but got ${result.shortCircuit}.`,
        );
        e.code = "ERR_INVALID_RETURN_PROPERTY_VALUE";
        throw e;
      }
      return result;
    };
  }
  return next;
}

function hasHook(kind) {
  for (const reg of __registeredHooks) if (reg[kind]) return true;
  return false;
}

// resolveFilename: the single resolve funnel (require, require.resolve, Module._load /
// _resolveFilename all land here). With hooks registered, run the chain over URLs and map the
// winning url back into the internal filename form ("node:x" or an absolute path).
function resolveFilename(specifier, fromDir, parentFilename) {
  if (!hasHook("resolve")) return defaultResolveFilename(specifier, fromDir);
  const defaultStep = (spec, context) => {
    const filename = defaultResolveFilename(String(spec), fromDir, context.conditions);
    return {
      url: filename.startsWith("node:") ? filename : pathToFileUrl(filename),
      shortCircuit: true,
    };
  };
  const run = chainHooks("resolve", defaultStep);
  const result = run(String(specifier), {
    conditions: hookConditions(),
    importAttributes: {},
    parentURL: parentFilename ? pathToFileUrl(parentFilename) : pathToFileUrl(fromDir + "/"),
  });
  const url = String(result.url);
  if (url.startsWith("node:") || isBuiltin(url)) return url.startsWith("node:") ? url : "node:" + url;
  if (url.startsWith("file://")) return __node.canonicalPath(fileUrlToPath(url));
  throw new Error(
    `registerHooks: resolve returned unsupported URL scheme '${url}' (file:// and node: are supported in lumen)`,
  );
}

// Compile CommonJS source into `module` via the wrapper — the shared back half of the `.js`
// extension handler, split out so a registerHooks load hook can feed transformed source in.
function compileCommonJS(source, filename) {
  const module = this;
  const dirname = path.dirname(filename);
  // A leading #! shebang line is stripped, as Node does, before wrapping.
  source = String(source).replace(/^#!.*/, "");
  const require = makeRequire(dirname, module);
  const compiled = __compileCommonJS(filename, source);
  compiled.call(module.exports, module.exports, require, module, filename, dirname);
}

// A load-hook `source` may be a string or a TypedArray/ArrayBuffer (Node accepts both).
function hookSourceToString(source) {
  if (typeof source === "string") return source;
  if (source instanceof ArrayBuffer) return Buffer.from(new Uint8Array(source)).toString("utf8");
  if (ArrayBuffer.isView(source)) {
    return Buffer.from(new Uint8Array(source.buffer, source.byteOffset, source.byteLength)).toString("utf8");
  }
  return String(source);
}

// Explicit extensions determine the format before the first synchronous load
// hook. Leave ambiguous .js files to the existing extension dispatch.
function requireFormat(filename) {
  switch (path.extname(filename)) {
    case ".cjs": return "commonjs";
    case ".mjs": return "module";
    case ".json": return "json";
    case ".node": return "addon";
  }
}

// With load hooks registered, run the chain for `filename` and materialize the result. Returns
// true when the hooks produced the module; false to fall through to the extension dispatch
// (builtin/addon results, i.e. source === null on a non-transformable format).
function loadViaHooks(module, filename) {
  const defaultStep = (u, _context) => {
    const url = String(u);
    if (url.startsWith("node:")) return { format: "builtin", source: null, shortCircuit: true };
    const p = url.startsWith("file://") ? fileUrlToPath(url) : url;
    const format = requireFormat(p);
    const source = format === "addon" ? null :
      format === "json" ? __node.readJsonText(p) : __node.readText(p);
    return { format, source, shortCircuit: true };
  };
  const run = chainHooks("load", defaultStep);
  const result = run(pathToFileUrl(filename), {
    format: requireFormat(filename),
    conditions: hookConditions(),
    importAttributes: {},
  });
  // Preserve the plugin object by reference. The ESM wrapper uses
  // module.exports as its default, including non-JSON values and cycles.
  if (result.format === "object") {
    module.exports = result.exports;
    objectModules.add(module);
    return true;
  }
  if (result.source == null) return false; // addon or builtin: extension dispatch handles it
  const source = hookSourceToString(result.source);
  if (result.format === "module") {
    // Use the hook's source, including edits, with the normal synchronous ESM cache.
    module.exports = exportsForRequire(__requireEsm(filename, source));
    return true;
  }
  if (result.format === "json") {
    module.exports = JSON.parse(source);
    return true;
  }
  if (result.format === undefined || result.format === "commonjs") {
    module._compile(source, filename);
    return true;
  }
  throw new Error(
    `registerHooks: load format '${result.format}' is not supported in lumen (module, commonjs and json are)`,
  );
}

function loadModule(filename, parent) {
  if (filename.startsWith("node:")) {
    return { exports: __builtins.get(checkedBuiltinName(filename)), filename, loaded: true };
  }
  const cached = cache.get(filename);
  if (cached) return cached;

  const module = new Module(filename, parent);
  module.filename = filename;
  cache.set(filename, module);
  if (parent) parent.children.push(module);

  // registerHooks load chain first (it can rewrite the source); otherwise — and for results the
  // hooks leave alone (addons) — dispatch on file extension through Module._extensions, exactly
  // as Node does: `.js`/`.cjs` run the module wrapper, `.json` is parsed, `.node` is dlopen'd for
  // its N-API registration. An unknown extension falls back to the `.js` loader, like Node.
  const body = bundledBodies?.get(filename);
  if (body) {
    const dir = path.dirname(filename);
    body.call(module.exports, module.exports, makeRequire(dir, module), module, filename, dir);
  } else if (!(hasHook("load") && loadViaHooks(module, filename))) {
    const ext = path.extname(filename);
    const handler = Module._extensions[ext] || Module._extensions[".js"];
    try {
      handler(module, filename);
    } catch (error) {
      cache.delete(filename);
      const index = parent ? parent.children.indexOf(module) : -1;
      if (index !== -1) parent.children.splice(index, 1);
      throw error;
    }
  }
  module.loaded = true;
  return module;
}

function makeRequire(fromDir, parentModule) {
  const parentFilename = parentModule && typeof parentModule.filename === "string" ? parentModule.filename : undefined;
  const require = function (specifier) {
    // Read the hook at call time. Keep the bound directory and avoid an
    // extra JS frame on the normal recursive loader path.
    if (Module._load !== _load) {
      const parent = parentModule || {path: fromDir, children: []};
      return Module._load(String(specifier), parent, false);
    }
    const spec = String(specifier);
    // A normal builtin require needs neither a synthetic filename nor a
    // temporary module record. Bundles and hooks can redirect even core names.
    if (!bundledPaths && __registeredHooks.length === 0) {
      const core = isCoreSpecifier(spec);
      if (core) return __builtins.get(core);
      return loadModule(resolveNonCore(spec, fromDir, workerConditions), parentModule).exports;
    }
    const filename = resolveFilename(spec, fromDir, parentFilename);
    return loadModule(filename, parentModule).exports;
  };
  // Node v22.16 quirk, mirrored deliberately: require.resolve() does NOT consult registerHooks
  // (only actual loads do) — verified against `node -e`.
  require.resolve = (specifier, options) => defaultResolveFilename(String(specifier), fromDir, options?.conditions, options?.paths);
  require.cache = Object.create(null);
  require.main = mainModule;
  Object.defineProperty(require, "cache", {
    get() {
      const obj = Object.create(null);
      for (const [k, v] of cache) obj[k] = v;
      return obj;
    },
  });
  return require;
}

let mainModule = null;

// Run `filename` as the program entry (require.main === module), returning its exports.
function runMain(filename, compiled, paths, bodies) {
  if (compiled) {
    bundledBodies = new Map(bodies);
    bundledPaths = new Map();
    for (const [from, specifier, target] of paths) {
      if (!bundledPaths.has(from)) bundledPaths.set(from, new Map());
      bundledPaths.get(from).set(specifier, target);
    }
  }
  const resolved = compiled ? filename : __node.canonicalPath(filename);
  const module = new Module(resolved, null);
  module.id = ".";
  module.filename = resolved;
  mainModule = module;
  cache.set(resolved, module);
  if (compiled) {
    const dir = path.dirname(resolved);
    compiled.call(module.exports, module.exports, makeRequire(dir, module), module, resolved, dir);
  } else {
    const ext = path.extname(resolved);
    const handler = Module._extensions[ext] || Module._extensions[".js"];
    handler(module, resolved);
  }
  module.loaded = true;
  return module.exports;
}

// A cwd-bound require for -e / the REPL, plus createRequire(fromPath) like node:module's.
const cwdRequire = makeRequire(process.cwd(), null);
globalThis.require = cwdRequire;

function createRequire(fromPath) {
  // Node accepts a path or a file: URL (string or URL object), e.g. createRequire(import.meta.url).
  let p = typeof fromPath === "object" && fromPath ? fromPath.href || String(fromPath) : String(fromPath);
  if (p.startsWith("file://")) p = p.slice(7).replace(/^\/([A-Za-z]:)/, "$1");
  const dir = __node.isDir(p) ? p : path.dirname(p);
  return makeRequire(dir, null);
}

// --- node:module surface -----------------------------------------------------------------
// `module`/`node:module` were not in `__builtins` when CORE was snapshotted at the top of this
// file (module.js is last and registers them right here), so add the bare name to the core set
// now — otherwise require('module') and require('node:module') would throw MODULE_NOT_FOUND, and
// isBuiltin('module') would be wrong. Only the bare name is a core specifier; "node:module" stays
// a __builtins alias key, not a member of CORE.
if (__allowsBuiltin("module")) CORE.add("module");

// The frozen list of core module names, mirroring node:module's `builtinModules` (bare names,
// no "node:" prefix), which now includes "module" itself.
const builtinModules = Object.freeze([...CORE].map(name => name === "sqlite" ? "node:sqlite" : name));

// isBuiltin(spec): true when `spec` — with an optional "node:" prefix — names a core module.
function isBuiltin(spec) {
  if (spec === "sqlite") return false;
  if (typeof spec !== "string") return false;
  return CORE.has(spec.startsWith("node:") ? spec.slice(5) : spec);
}

// Normalize a path or a file: URL (string or URL object) to a filesystem path — the same shape
// createRequire accepts above.
function toFsPath(input) {
  let p = typeof input === "object" && input ? input.href || String(input) : String(input);
  if (p.startsWith("file://")) p = p.slice(7).replace(/^\/([A-Za-z]:)/, "$1");
  return p;
}

// The pieces of Node's constants surface we can represent. Only the compile-cache status enum is
// public today; lumen never enables the cache, so DISABLED is the only value it reports back.
const constants = {
  compileCacheStatus: { FAILED: 0, ENABLED: 1, ALREADY_ENABLED: 2, DISABLED: 3 },
};

// The module wrapper strings Node exposes so tools can reconstruct the `(function (exports, ...))`
// preamble; kept identical to Node's so byte-offset math in coverage/source tooling lines up.
const wrapper = ["(function (exports, require, module, __filename, __dirname) { ", "\n});"];
function wrap(source) {
  return wrapper[0] + source + wrapper[1];
}

// An ESM module can explicitly choose what CommonJS callers receive.
// Keep the original namespace intact for subsequent imports.
function exportsForRequire(namespace) {
  return Object.hasOwn(namespace, "module.exports") ? namespace["module.exports"] : namespace;
}

function loadAsEsm(module, filename) {
  const namespace = __requireEsm(filename);
  if (namespace === undefined) return false;
  module.exports = exportsForRequire(namespace);
  return true;
}

function loadTypeScript(module, filename) {
  if (!filename.endsWith(".cts") && loadAsEsm(module, filename)) return;
  module._compile(stripTypeScriptTypes(__node.readText(filename), { sourceUrl: filename }), filename);
}

// Node's per-extension loaders. loadModule() above dispatches through these, so replacing or
// wrapping an entry (as ts-node / pirates do) actually takes effect — real behavior, not a stub.
const _extensions = {
  ".js": function (module, filename) {
    if (filename.endsWith(".ts")) return loadTypeScript(module, filename);
    if ((filename.endsWith(".mjs") || filename.endsWith(".js")) && loadAsEsm(module, filename)) return;
    module._compile(__node.readText(filename), filename);
  },
  ".ts": loadTypeScript,
  ".mts": loadTypeScript,
  ".cts": loadTypeScript,
  ".json": function (module, filename) {
    module.exports = JSON.parse(__node.readJsonText(filename));
  },
  ".node": function (module, filename) {
    module.exports = __node.loadNativeAddon(filename);
  },
};

// File-backed CommonJS modules share the public prototype.
function Module(id = "", parent) {
  this.id = id;
  this.path = id ? path.dirname(id) : ".";
  this.exports = {};
  this.filename = null;
  this.loaded = false;
  this.children = [];
  this.parent = parent;
  this.paths = [];
}
Module.prototype._compile = compileCommonJS;
// A require() bound to this module instance's directory, like Node's Module.prototype.require.
Module.prototype.require = function (id) {
  return makeRequire(this.path || process.cwd(), this)(String(id));
};

// node_modules lookup paths for `from`, walking to the filesystem root (Node's _nodeModulePaths).
function nodeModulePaths(from) {
  const paths = [];
  let dir = path.resolve(String(from));
  while (true) {
    if (path.basename(dir) !== "node_modules") paths.push(path.join(dir, "node_modules"));
    const parent = path.dirname(dir);
    if (parent === dir) break;
    dir = parent;
  }
  return paths;
}

// The dir a module-ish `parent` resolves specifiers from (its `path`, else its `filename`'s dir).
function parentDir(parent) {
  if (parent && typeof parent.path === "string") return parent.path;
  if (parent && typeof parent.filename === "string") return path.dirname(parent.filename);
  return process.cwd();
}

// Module._resolveFilename(request, parent): like require.resolve, but core modules come back in
// the specifier's own form ("fs" / "node:fs"), matching Node rather than our internal "node:" tag.
function _resolveFilename(request, parent) {
  const spec = String(request);
  if (isBuiltin(spec)) return spec;
  // Like require.resolve, Node v22.16's _resolveFilename does not consult registerHooks.
  return defaultResolveFilename(spec, parentDir(parent));
}

// Module._load(request, parent, isMain): resolve then load, returning the module's exports.
function _load(request, parent, isMain) {
  const filename = resolveFilename(String(request), parentDir(parent), parent?.filename);
  const mod = loadModule(filename, parent);
  if (isMain) mainModule = mod;
  return mod.exports;
}

// Module._findPath(request, paths): first existing file/dir for `request` under any of `paths`,
// else false — the primitive resolveFilename builds on, exposed for parity.
function _findPath(request, paths) {
  for (const p of paths || []) {
    const base = path.resolve(String(p), String(request));
    const found = loadAsFile(base) || loadAsDirectory(base);
    if (found) return __node.canonicalPath(found);
  }
  return false;
}

// Module._resolveLookupPaths(request, parent): the search paths for a bare specifier (null for
// relative/absolute/core requests, as Node returns).
function _resolveLookupPaths(request, parent) {
  const spec = String(request);
  if (isBuiltin(spec)) return null;
  if (spec.startsWith("./") || spec.startsWith("../") || spec.startsWith("/")) return null;
  return nodeModulePaths(parentDir(parent)).concat(globalModulePaths());
}

// Module.runMain(): run the process entry point (process.argv[1]) as the main module.
function moduleRunMain(main) {
  const entry = main != null ? String(main) : process.argv && process.argv[1];
  if (!entry) throw new Error("Module.runMain: no entry point (process.argv[1] is empty)");
  return runMain(entry);
}

// findPackageJSON(specifier, base): the nearest package.json for a resolved specifier, walking up
// from its directory. Experimental in Node; a real filesystem walk here, undefined if none found.
function findPackageJSON(specifier, base) {
  let dir;
  try {
    const fromInput = base != null ? toFsPath(base) : process.cwd();
    const fromDir = __node.isDir(fromInput) ? fromInput : path.dirname(fromInput);
    const resolved = resolveFilename(String(specifier), fromDir);
    if (resolved.startsWith("node:")) return undefined;
    dir = path.dirname(resolved);
  } catch (e) {
    return undefined;
  }
  while (true) {
    const pkg = path.join(dir, "package.json");
    if (__node.isFile(pkg)) return pkg;
    const parent = path.dirname(dir);
    if (parent === dir) return undefined;
    dir = parent;
  }
}

// A package scope ends at its nearest manifest or a node_modules boundary.
function nearestPackageScope(start) {
  let dir = path.resolve(start);
  while (path.basename(dir) !== "node_modules") {
    const manifest = path.join(dir, "package.json");
    if (__node.isFile(manifest)) {
      return {root: dir, manifest, config: JSON.parse(__node.readText(manifest))};
    }
    const parent = path.dirname(dir);
    if (parent === dir) break;
    dir = parent;
  }
  return null;
}

// Only synthetic modules already evaluated have bindings to refresh.
// The generated callback captures the original fixed list of export names.
const builtinRefresh = new Map();
function syncBuiltinESMExports() {
  for (const [name, refresh] of builtinRefresh) refresh(__builtins.get(name));
}

// Source-maps: lumen carries no per-frame source information (see the placeholder CallSites in
// preamble.js), so there are no maps to hand back. The support flags are honest state — settable
// and observable — but toggling them cannot make maps materialize.
let __sourceMapsSupport = { enabled: false, nodeModules: false, generatedCode: false };
function getSourceMapsSupport() {
  return { ...__sourceMapsSupport };
}
function setSourceMapsSupport(enabled, options) {
  __sourceMapsSupport = {
    enabled: !!enabled,
    nodeModules: !!(options && options.nodeModules),
    generatedCode: !!(options && options.generatedCode),
  };
}
// Source map v3 stores signed, base64 VLQ deltas. Only the generated
// column resets at a line break. A missing name is local to its segment.
const sourceMapEntries = new WeakMap();
function decodeMappings(payload) {
  const digits = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
  const entries = [];
  let source = 0, line = 0, column = 0, name = 0, generatedLine = 0;
  for (const row of (payload.mappings || "").split(";")) {
    let generatedColumn = 0;
    for (const segment of row.split(",")) {
      if (!segment) continue;
      const fields = [];
      let value = 0, scale = 1;
      for (const char of segment) {
        const digit = digits.indexOf(char);
        if (digit < 0 || scale > 2 ** 30) return [];
        value += (digit & 31) * scale;
        if (digit & 32) { scale *= 32; continue; }
        fields.push((value & 1 ? -1 : 1) * Math.floor(value / 2));
        value = 0;
        scale = 1;
      }
      if (scale !== 1 || ![1, 4, 5].includes(fields.length)) return [];
      generatedColumn += fields[0];
      const entry = {generatedLine, generatedColumn};
      if (fields.length > 1) {
        source += fields[1];
        line += fields[2];
        column += fields[3];
        entry.originalSource = payload.sources[source];
        entry.originalLine = line;
        entry.originalColumn = column;
        if (fields.length === 5) entry.name = payload.names?.[name += fields[4]];
      }
      entries.push(entry);
    }
    generatedLine++;
  }
  return entries;
}

function SourceMap(payload, opts) {
  const lineLengths = (opts && opts.lineLengths) || [];
  Object.defineProperty(this, "payload", { enumerable: true, get: () => payload });
  Object.defineProperty(this, "lineLengths", { enumerable: true, get: () => lineLengths });
}
SourceMap.prototype.findEntry = function (line, column) {
  if (!sourceMapEntries.has(this)) sourceMapEntries.set(this, decodeMappings(this.payload));
  const entries = sourceMapEntries.get(this);
  let lo = 0, hi = entries.length;
  while (lo < hi) {
    const mid = Math.floor((lo + hi) / 2);
    const entry = entries[mid];
    if (entry.generatedLine < line || (entry.generatedLine === line && entry.generatedColumn <= column)) {
      lo = mid + 1;
    } else hi = mid;
  }
  return lo ? { ...entries[lo - 1] } : {};
};
SourceMap.prototype.findOrigin = function () {
  return {};
};
// findSourceMap(path): undefined — lumen registers no maps, which is a valid Node result.
function findSourceMap() {
  return undefined;
}

// Lumen caches validated parse trees. Entries are build-specific and written eagerly,
// so flushCompileCache has no pending writes to drain.
function enableCompileCache(options) {
  const invalidDirectory = () => {
    const error = new TypeError('cacheDir should be a string');
    error.code = 'ERR_INVALID_ARG_TYPE';
    throw error;
  };
  if (options !== undefined && typeof options !== 'string' && (options === null || typeof options !== 'object')) invalidDirectory();
  let directory = typeof options === 'string' ? options : options?.directory;
  if (directory !== undefined && typeof directory !== 'string') invalidDirectory();
  if (process.env.NODE_DISABLE_COMPILE_CACHE === '1') {
    return { status: constants.compileCacheStatus.DISABLED, message: 'Disabled by NODE_DISABLE_COMPILE_CACHE' };
  }
  const current = getCompileCacheDir();
  if (current !== undefined) return { status: constants.compileCacheStatus.ALREADY_ENABLED, directory: current };
  if (directory === undefined) directory = process.env.NODE_COMPILE_CACHE;
  if (directory !== undefined && typeof directory !== 'string') invalidDirectory();
  return { ...__node.enableCompileCache(directory) };
}
function getCompileCacheDir() {
  return __node.getCompileCacheDir();
}
function flushCompileCache() {}

// registerHooks({ resolve, load }) — Node's SYNC module customization hooks, wired into the
// resolve/load funnels above (see the "__registeredHooks" section). Returns { deregister }.
function registerHooks(hooks) {
  if (hooks == null || typeof hooks !== "object") {
    throw new TypeError(`Cannot destructure property 'resolve' of 'hooks' as it is ${hooks === null ? "null" : typeof hooks}.`);
  }
  const entry = { resolve: hooks.resolve, load: hooks.load };
  for (const name of ["resolve", "load"]) {
    if (entry[name] !== undefined && typeof entry[name] !== "function") {
      const e = new TypeError(
        `The "hooks.${name}" property must be of type function. Received type ${typeof entry[name]}`,
      );
      e.code = "ERR_INVALID_ARG_TYPE";
      throw e;
    }
  }
  __registeredHooks.push(entry);
  __registerImportHook(runImportHooks);
  return {
    deregister() {
      const i = __registeredHooks.indexOf(entry);
      if (i >= 0) __registeredHooks.splice(i, 1);
      if (!__registeredHooks.length && !importHooks.length) __registerImportHook(null);
    },
  };
}

// Async hooks run in this realm. The engine hands dynamic imports back to
// the chain, then links the returned source under its canonical cache key.
const importHooks = [];
function asyncChain(hooks, kind, fallback) {
  let next = fallback;
  for (const entry of hooks) {
    if (!entry.loader[kind]) continue;
    const previous = next;
    next = async (input, context) => {
      let delegated = false;
      const result = await entry.loader[kind](input, context, (value, ctx = context) => {
        delegated = true;
        return previous(value, ctx);
      });
      if (!delegated && result?.shortCircuit !== true) {
        const error = new Error(kind + " hook must call next or short circuit");
        error.code = "ERR_LOADER_CHAIN_INCOMPLETE";
        throw error;
      }
      return result;
    };
  }
  return next;
}
async function runImportHooks(specifier, parentURL, importAttributes = {}) {
  const hooks = importHooks.slice();
  for (const entry of hooks) await entry.ready;
  const sources = new Map();
  function fetchSource(name, parent, attributes) {
    const type = attributes?.type;
    const [key, source] = __fetchImportSource(name, parent, type);
    const builtin = key === "bun" || key === "bun:sqlite" ||
      (key.startsWith("node:") && !key.slice(5).includes(":") &&
       key !== "node:bun" && __builtins.has(key.slice(5)));
    const url = builtin ? key : pathToFileUrl(key);
    const format = builtin ? "builtin" : (["json", "text", "bytes"].includes(type) ? type : "module");
    sources.set(url, {key, source, format});
    return {url, format};
  }
  // Synchronous hooks must receive a synchronous next() result. Wrap
  // that chain with asynchronous loaders only when register() was used.
  const resolve = chainHooks("resolve", (name, ctx) =>
    fetchSource(name, ctx.parentURL, ctx.importAttributes));
  const context = {parentURL, conditions:["node", "import", "default", ...workerConditions], importAttributes};
  const resolved = hooks.length
    ? await asyncChain(hooks, "resolve", resolve)(specifier, context)
    : resolve(specifier, context);
  const {url, format} = resolved;
  if (typeof url !== "string") throw new TypeError("resolve hook must return a URL");
  const key = sources.get(url)?.key ?? (url.startsWith("file://") ? fileUrlToPath(url) : url);
  // Bun.plugin can supply an object with methods and cycles. Read the
  // cached exports directly to avoid serializing it or running hooks twice.
  const importObject = () => __importSource(key,
    "export default globalThis.require.cache[" + JSON.stringify(key) + "].exports;");
  if (objectModules.has(cache.get(key))) return importObject();
  const load = chainHooks("load", (name, ctx) => {
    const canonical = sources.has(name) ? name : fetchSource(name, parentURL, ctx.importAttributes).url;
    const {format, source} = sources.get(canonical);
    return {format, source};
  });
  const loadContext = {format, importAttributes:resolved.importAttributes ?? context.importAttributes};
  const result = hooks.length
    ? await asyncChain(hooks, "load", load)(url, loadContext)
    : load(url, loadContext);
  if (result.format === "object") {
    const module = new Module(key);
    module.filename = key;
    module.exports = result.exports;
    module.loaded = true;
    objectModules.add(module);
    cache.set(key, module);
    return importObject();
  }
  if (!["module", "builtin", "json", "text", "bytes"].includes(result.format)) {
    throw new TypeError("Unsupported loader format: " + result.format);
  }
  if (result.source == null) throw new TypeError("load hook must return module source");
  const source = typeof result.source === "string" ? result.source : new TextDecoder().decode(result.source);
  return __importSource(key, source, result.format);
}
function register(specifier, parentURL, options = {}) {
  if (parentURL && typeof parentURL === "object" && !(parentURL instanceof URL)) {
    options = parentURL;
    parentURL = options.parentURL;
  }
  const base = String(parentURL || pathToFileUrl(process.cwd() + "/"));
  const name = String(specifier);
  const parentPath = fileUrlToPath(base);
  const directory = base.endsWith("/") ? parentPath : path.dirname(parentPath);
  const filename = name.startsWith("file://") ? fileUrlToPath(name) : defaultResolveFilename(name, directory);
  const loader = __requireEsm(filename);
  if (!loader) throw new TypeError("register requires an ES module loader");
  for (const key of ["initialize", "resolve", "load"]) {
    if (loader[key] !== undefined && typeof loader[key] !== "function") throw new TypeError(key + " must be a function");
  }
  const ready = loader.initialize?.(options.data);
  importHooks.push({loader, ready});
  __registerImportHook(runImportHooks);
}
const stripTypeScriptTypes = globalThis.__lumenStripTypeScriptTypes;

// Node's `require('module')` is the Module constructor itself, with every named export hung off it
// as a static (so require('module') === require('module').Module). Mirror that exactly.
Module.Module = Module;
Module.SourceMap = SourceMap;
Module.builtinModules = builtinModules;
Module.constants = constants;
Module.createRequire = createRequire;
Module.isBuiltin = isBuiltin;
Module.syncBuiltinESMExports = syncBuiltinESMExports;
Module.findSourceMap = findSourceMap;
Module.getSourceMapsSupport = getSourceMapsSupport;
Module.setSourceMapsSupport = setSourceMapsSupport;
Module.findPackageJSON = findPackageJSON;
Module.register = register;
Module.registerHooks = registerHooks;
Module.stripTypeScriptTypes = stripTypeScriptTypes;
Module.enableCompileCache = enableCompileCache;
Module.getCompileCacheDir = getCompileCacheDir;
Module.flushCompileCache = flushCompileCache;
Module.runMain = moduleRunMain;
// wrap/wrapper are non-enumerable in Node (they stay off Object.keys(module)), so define them so.
Object.defineProperty(Module, "wrap", { value: wrap, writable: true, configurable: true });
Object.defineProperty(Module, "wrapper", { value: wrapper, writable: true, configurable: true });
Module._extensions = _extensions;
Module._pathCache = Object.create(null);
Module._debug = function () {};
Module._findPath = _findPath;
Module._nodeModulePaths = nodeModulePaths;
Module._resolveFilename = _resolveFilename;
Module._resolveLookupPaths = _resolveLookupPaths;
Module._load = _load;
Module._initPaths = function () { configuredPaths = readGlobalPaths(); };
Module._preloadModules = function () {};
// _cache mirrors the live require cache.
Object.defineProperty(Module, "_cache", {
  enumerable: true,
  get() {
    const obj = Object.create(null);
    for (const [k, v] of cache) obj[k] = v;
    return obj;
  },
});
// process.env is populated after this glue runs. Snapshot on first use; _initPaths refreshes it.
let configuredPaths;
function globalModulePaths() {
  return configuredPaths ??= readGlobalPaths();
}

function readGlobalPaths() {
  const home = process.env.HOME || process.env.USERPROFILE || "";
  const list = process.env.NODE_PATH?.split(path.delimiter).filter(Boolean) || [];
  if (home) list.push(path.join(home, ".node_modules"), path.join(home, ".node_libraries"));
  return list;
}

Object.defineProperty(Module, "globalPaths", { enumerable: true, get: () => globalModulePaths().slice() });

__builtins.set("module", Module);
__builtins.set("node:module", Module);

// Exposed to the CLI (via a tiny bootstrap) to run a file as the main module.
globalThis.__runMain = runMain;
globalThis.__resolveCommonJS = defaultResolveFilename;

// --- ESM interop: synthetic re-export modules for the builtins ---
// Capture enumerable export names while the builtins are assembled. The runtime loader
// generates synthetic module source without executing a JS loop for every exported key.
globalThis.__esmBuiltin = (name, refresh) => {
  if (!__allowsBuiltin(name)) return undefined;
  const value = __builtins.get(name);
  if (refresh) {
    refresh(value);
    if (name !== "bun" && !name.startsWith("bun:")) builtinRefresh.set(name, refresh);
  }
  return value;
};

// `process` is populated (env/argv/…) by the runtime *after* this glue runs, so enumerating its
// keys here would miss them. Emit a fixed superset of its named exports instead; each reads the
// live `process` object at import time (missing ones are harmless `undefined`).
const PROCESS_EXPORTS = [
  "env", "argv", "argv0", "execArgv", "execPath", "platform", "arch", "pid", "ppid",
  "version", "versions", "cwd", "chdir", "exit", "exitCode", "nextTick", "hrtime",
  "stdout", "stderr", "stdin", "title", "on", "once", "off", "emit", "emitWarning",
  "memoryUsage", "uptime", "features", "release", "config", "kill", "umask",
  "allowedNodeEnvironmentFlags", "setSourceMapsEnabled",
  "getuid", "geteuid", "getgid", "getegid", "getgroups",
  "setuid", "seteuid", "setgid", "setegid", "setgroups", "initgroups",
];

// Capture names once, before user code can mutate CommonJS exports.
globalThis.__builtinNames = __node.captureBuiltinExports(
  __builtins, __builtinAllowlist, PROCESS_EXPORTS.join(",")
);
