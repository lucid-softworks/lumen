// Factories are passed in from outside this scope so runtime names cannot
// shadow application globals. Numeric IDs are stable across diamond imports.
(function (entries, files, hostRequire) {
  const cache = [];
  const failures = [];
  function namespace(value) {
    const ns = Object.create(null);
    ns.default = value;
    if (value != null) {
      for (const key of Object.keys(Object(value))) {
        if (key !== "default")
          Object.defineProperty(ns, key, {enumerable: true, get: () => value[key]});
      }
    }
    return ns;
  }

  function load(id) {
    if (typeof id === "string") {
      const exports = hostRequire(id);
      return {exports, ns: namespace(exports)};
    }
    if (cache[id]) {
      if (Object.hasOwn(failures, id)) throw failures[id];
      return cache[id];
    }
    const [filename, dirname, run, imports, lazy, requires] = files[id];
    const ns = Object.create(null);
    const mod = cache[id] = {filename, exports: ns, ns, loaded: false};
    if (requires) {
      function localRequire(name) {
        return Object.hasOwn(requires, name) ? load(requires[name]).exports : hostRequire(name);
      }
      localRequire.main = cache[entries[0]];
      mod.exports = {};
      try {
        run.call(mod.exports, mod.exports, localRequire, mod, filename, dirname);
        mod.ns = namespace(mod.exports);
        mod.loaded = true;
      } catch (error) {
        delete cache[id];
        throw error;
      }
    } else {
      try {
        const deps = imports.map(load);
        function bind(key, get) {
          Object.defineProperty(ns, key, {enumerable: true, get});
        }
        // Preserve getter identity across re-export paths. A diamond reaching
        // the same binding is unambiguous even if it goes through two barrels.
        function binding(obj, key) {
          return Object.getOwnPropertyDescriptor(obj, key)?.get ?? (() => obj[key]);
        }
        function evaluate() {
          return run({
            deps: deps.map(dep => dep.ns),
            bind,
            alias(key, original) {
              bind(key, binding(ns, original));
            },
            get(obj, name) {
              if (!(name in obj)) throw new SyntaxError("Missing export " + name + " imported by " + filename);
              return obj[name];
            },
            forward(key, obj, name) {
              if (!Object.hasOwn(obj, name)) {
                const source = deps.find(dep => dep.ns === obj);
                const check = () => {
                  if (!Object.hasOwn(obj, name)) throw new SyntaxError("Missing export " + name + " re-exported by " + filename);
                };
                // A cycle can expose the namespace before the source registers its exports.
                if (source && source.loaded === false) (source.checks ??= []).push(check);
                else check();
              }
              bind(key, binding(obj, name));
            },
            linked() {
              mod.loaded = true;
              if (mod.checks) {
                for (const check of mod.checks) check();
                delete mod.checks;
              }
            },
            stars(sources) {
              const candidates = new Map();
              for (const obj of sources) {
                for (const key of Object.keys(obj)) {
                  if (key === "default" || Object.hasOwn(ns, key)) continue;
                  const get = binding(obj, key);
                  const prior = candidates.get(key);
                  candidates.set(key, prior === undefined || prior === get ? get : null);
                }
              }
              for (const [key, get] of candidates) {
                if (get !== null) bind(key, get);
              }
            },
            meta: {filename, dirname, url: "file://" + filename, main: entries.includes(id)},
            lazy(index) {
              return Promise.resolve().then(() => {
                const dep = load(lazy[index]);
                return dep.ready ? dep.ready.then(() => dep.ns) : dep.ns;
              });
            }
          });
        }
        const pending = deps.filter(dep => dep.ready);
        mod.ready = pending.length ? Promise.all(pending.map(dep => dep.ready)).then(evaluate) : evaluate();
      } catch (error) {
        // Cycles need the early cache entry. Retain even a thrown undefined.
        failures[id] = error;
        throw error;
      }
    }
    return mod;
  }
  let pending;
  for (const id of entries) {
    pending = pending ? pending.then(() => load(id).ready) : load(id).ready;
  }
  if (typeof module !== "undefined") module.exports = cache[entries[0]].exports;
})
