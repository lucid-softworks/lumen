(() => {
  // Match the Bun global in every realm.
  Object.defineProperty(globalThis, "Deno", {
    value: globalThis.Deno, writable: true, enumerable: false, configurable: true,
  });
  const env = globalThis.__denoEnv, read = globalThis.__denoRead;
  delete globalThis.__denoEnv;
  delete globalThis.__denoRead;
  const errors = {};
  for (const name of ["NotCapable", "NotFound", "PermissionDenied", "IsADirectory"]) {
    errors[name] = class extends Error {
      constructor(message) { super(message); this.name = name; }
    };
  }
  function failure(error, kind, key) {
    if (error.message === "NotCapable") {
      return new errors.NotCapable(`Requires ${kind} access to "${key}", run again with the --allow-${kind} flag`);
    }
    if (Object.hasOwn(errors, error.message)) return new errors[error.message](`${error.message}: readfile '${key}'`);
    return error;
  }
  function pathOf(path) {
    if (path instanceof URL) {
      if (path.protocol !== "file:" || path.host) throw new TypeError("Expected a local file URL");
      const value = decodeURIComponent(path.pathname);
      return process.platform === "win32" ? value.replace(/^\/([a-z]:)/i, "$1") : value;
    }
    if (typeof path !== "string") throw new TypeError("Expected a path or file URL");
    return path;
  }
  Deno.errors = errors;
  Deno.env = {
    get(key) {
      if (typeof key !== "string" || !key || /[=\0]/.test(key)) throw new TypeError("Invalid environment key");
      try { return env(key); } catch (error) { throw failure(error, "env", key); }
    },
  };
  function readSync(path, binary) {
    path = pathOf(path);
    try { return read(path, binary); } catch (error) { throw failure(error, "read", path); }
  }
  async function readAsync(path, binary) {
    path = pathOf(path);
    try { return await new Promise((resolve, reject) => read(path, binary, resolve, reject)); }
    catch (error) { throw failure(error, "read", path); }
  }
  Deno.readFileSync = path => readSync(path, true);
  Deno.readFile = path => readAsync(path, true);
  Deno.readTextFileSync = path => readSync(path, false);
  Deno.readTextFile = path => readAsync(path, false);
})();
