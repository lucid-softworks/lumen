(() => {
  "use strict";
  const __worker = globalThis.__worker;
  delete globalThis.__worker;
  // node:worker_threads (lumen-node glue) drives the same ops; hand them over via a hidden global.
  Object.defineProperty(globalThis, "__lumenWorkerOps", {
    value: __worker, configurable: true, enumerable: false, writable: false,
  });
  const serialize = globalThis.__serializeForClone;
  const deserialize = globalThis.__deserializeClone;

  // The worker channel carries diagnostics as text. Rebuild standard
  // exceptions in the parent realm without looking up arbitrary globals.
  const errorTypes = { Error, TypeError, RangeError, ReferenceError, SyntaxError, EvalError, URIError };
  function workerError(message) {
    const match = /^(?:Uncaught )?([A-Za-z]+Error|Error): ([\s\S]*)$/.exec(message);
    if (!match || !Object.prototype.hasOwnProperty.call(errorTypes, match[1])) return undefined;
    return new errorTypes[match[1]](match[2]);
  }

  class Worker extends EventTarget {
    #id;
    #terminated = false;
    constructor(scriptURL, options = {}) {
      super();
      if (arguments.length === 0) throw new TypeError("Worker requires a scriptURL");
      options = options && typeof options === "object" ? options : {};
      const isModule = options.type === "module";
      let path = String(scriptURL);
      if (path.startsWith("file://")) {
        // Refuse encoded separators before the single decode, as fileURLToPath and the module loader do.
        // On Windows a backslash is a separator too, so %5C must be refused as well.
        const encodedSep = process.platform === "win32" ? /%2f|%5c/i : /%2f/i;
        if (encodedSep.test(path.slice(7))) {
          const e = new TypeError("File URL path must not include encoded / characters");
          e.code = "ERR_INVALID_FILE_URL_PATH";
          throw e;
        }
        path = decodeURIComponent(path.slice(7));
        // On Windows `file:///C:/x` leaves a leading `/` before the drive letter; drop it as the
        // ESM resolver does (esm.rs file_url_to_path), so the read gets `C:/x`.
        if (process.platform === "win32" && /^\/[A-Za-z]:/.test(path)) path = path.slice(1);
      }
      const name = options.name;
      const value = options.preload;
      const preload = value === undefined ? [] : Array.isArray(value) ? value : [value];
      for (const path of preload) {
        if (typeof path !== "string" || !path) throw new TypeError("Worker preload expects module paths");
      }
      const init = serialize({name: name === undefined ? "" : String(name), data: options.data, preload});
      this.#id = __worker.spawn(path, isModule, (kind, ...args) => this.#onEvent(kind, args), {init}).id;
    }
    postMessage(message, _transfer) {
      if (this.#terminated) return;
      let bytes;
      try { bytes = serialize(message); }
      catch (e) { throw e; } // DataCloneError surfaces to the caller
      __worker.post(this.#id, bytes);
    }
    terminate() {
      if (this.#terminated) return;
      this.#terminated = true;
      __worker.terminate(this.#id);
    }
    #fire(type, event) {
      const h = this["on" + type];
      if (typeof h === "function") { try { h.call(this, event); } catch (e) { reportError(e); } }
      this.dispatchEvent(event);
    }
    #onEvent(kind, args) {
      // An inbox read can already be queued when terminate() stops the worker.
      if (this.#terminated) return;
      if (kind === "message") {
        let data;
        try { data = deserialize(args[0]); }
        catch { this.#fire("messageerror", new MessageEvent("messageerror", {})); return; }
        this.#fire("message", new MessageEvent("message", { data }));
      } else if (kind === "error") {
        this.#fire("error", new ErrorEvent("error", { message: args[0], error: workerError(args[0]) }));
      } else if (kind === "exit") {
        this.#terminated = true;
      }
      // "online" is a node-mode event; the web Worker has no counterpart and ignores it.
    }
  }
  for (const name of ["message", "messageerror", "error"]) {
    Object.defineProperty(Worker.prototype, "on" + name, {
      configurable: true, enumerable: true, writable: true, value: null,
    });
  }
  globalThis.Worker = Worker;
})();
