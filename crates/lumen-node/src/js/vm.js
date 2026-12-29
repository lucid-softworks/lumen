// ---- node:vm ----------------------------------------------------------------------------------
// The engine can eval (globalThis.eval and `new Function` both work), so the pieces of `vm` that
// only need "run this string" are real: `runInThisContext`, `Script`, `compileFunction`.
//
// Contexts are best-effort. Node's `createContext` builds a brand-new global object with fresh
// copies of every intrinsic (Object, Array, ...) that the sandboxed code sees instead of the
// host's. lumen cannot mint a second set of intrinsics from JS, so `runInContext` isolates the
// *variable environment* only: a `with`-over-Proxy whose `has` trap claims every name, so free
// identifiers in the code resolve against the sandbox object rather than escaping to the caller's
// scope. Names the sandbox does not define fall through to the host's globals (same Object/Array
// identity). This matches Node's loose contract for the common "eval a config/expression against a
// supplied object" case, but it is NOT a security boundary and shares host intrinsics — do not use
// it to run untrusted code.
{
  // Indirect eval always evaluates in the global lexical scope, which is exactly the semantics of
  // `runInThisContext`. Capturing it via a comma-expression call keeps it indirect.
  const indirectEval = eval;
  const makeSymbol = Symbol;
  __deferBuiltin("vm", "Script compileFunction constants createContext createScript isContext measureMemory runInContext runInNewContext runInThisContext", () => {
  const runInGlobal = (code) => (0, indirectEval)(code);

  const contexts = new primordials.WeakMap();

  // Build the `with`-scope proxy over a contextified sandbox (see file header).
  const proxyFor = (sandbox) =>
    new Proxy(sandbox, {
      // Each free read invokes has twice and get for both @@unscopables
      // and the name. Native traps avoid re-entering JS at each step.
      has: __node.vmHas,
      get: __node.vmGet,
      set(target, key, value) {
        target[key] = value;
        return true;
      },
      deleteProperty(target, key) {
        delete target[key];
        return true;
      },
    });

  // Keep declared names separate from ordinary sandbox properties, which
  // subsequent scripts may shadow with lexical declarations.
  const runWithSandbox = (code, sandbox, options) => {
    let hook;
    const load = options?.importModuleDynamically;
    if (load !== undefined && load !== constants.USE_MAIN_CONTEXT_DEFAULT_LOADER) {
      if (typeof load !== "function") throw new TypeError("Expected a dynamic import callback");
      const referrer = options instanceof Script ? options : new Script(code, options);
      hook = (specifier, opts) =>
        load(specifier, referrer, opts?.with ?? {}, "evaluation");
    }
    const { scope, global, names } = contexts.get(sandbox);
    return __node.vmRun(code, scope, sandbox, names, hook, global);
  };

  const contextify = (sandbox) => {
    if (sandbox === undefined) sandbox = {};
    if (typeof sandbox !== "object" || sandbox === null) {
      throw new TypeError("The \"contextObject\" argument must be an object.");
    }
    if (!contexts.has(sandbox)) {
      // The scope claims every assignment. The visible global must instead
      // report actual membership and keep its identity across script runs.
      const global = new Proxy(sandbox, {
        has(target, key) { return key in target || key in globalThis; },
        get(target, key) {
          if (key === "globalThis" && !(key in target)) return global;
          return __node.vmGet(target, key);
        },
      });
      contexts.set(sandbox, { scope: proxyFor(sandbox), global, names: Object.create(null) });
    }
    return sandbox;
  };

  const execute = (options, run) => {
    const timeout = options == null ? undefined : options.timeout;
    return timeout === undefined ? run() : __node.vmTimeout(run, timeout);
  };

  class Script {
    constructor(code, options = {}) {
      this.importModuleDynamically = options?.importModuleDynamically;
      this.code = code === undefined ? "undefined" : String(code);
      this.filename = (options && options.filename) || "evalmachine.<anonymous>";
      // Compile eagerly so a SyntaxError surfaces at construction, like Node. `new Function`
      // parses the body without running it.
      try {
        new Function(this.code);
      } catch (e) {
        if (e instanceof SyntaxError) throw e;
      }
    }
    runInThisContext(options) {
      return execute(options, () => runInGlobal(this.code));
    }
    runInContext(contextifiedObject, options) {
      if (!contexts.has(contextifiedObject)) {
        throw new TypeError("The \"contextifiedObject\" argument must be a vm.Context.");
      }
      return execute(options, () => runWithSandbox(this.code, contextifiedObject, this));
    }
    runInNewContext(sandbox, options) {
      return execute(options, () => runWithSandbox(this.code, contextify(sandbox), this));
    }
    createCachedData() {
      throw new Error("vm.Script.createCachedData is not supported in lumen");
    }
  }

  const runInThisContext = (code, options) => execute(options, () => runInGlobal(String(code)));
  const createContext = (sandbox) => contextify(sandbox);
  const isContext = (sandbox) => contexts.has(sandbox);
  const runInContext = (code, contextifiedObject, options) => {
    if (!contexts.has(contextifiedObject)) {
      throw new TypeError("The \"contextifiedObject\" argument must be a vm.Context.");
    }
    return execute(options, () => runWithSandbox(String(code), contextifiedObject, options));
  };
  const runInNewContext = (code, sandbox, options) => execute(options, () => runWithSandbox(String(code), contextify(sandbox), options));
  const createScript = (code, options) => new Script(code, options);

  const compileFunction = (code, params = [], options = {}) => {
    const extensions = options.contextExtensions === undefined ? [] : options.contextExtensions;
    if (!Array.isArray(extensions)) throw new TypeError("contextExtensions must be an array");
    let scopes = "";
    for (let i = 0; i < extensions.length; i++) {
      const obj = extensions[i];
      if (obj === null || typeof obj !== "object") throw new TypeError("Expected a context extension object");
      scopes += "with (this[" + i + "]) {";
    }
    const args = Array.isArray(params) ? params.map(String) : [];
    const body = code === undefined ? "" : String(code);
    // Validate parameters and body independently before embedding them in the factory.
    const fn = new Function(...args, body);
    if (!extensions.length) return fn;
    // Keep the with scopes outside the function so strict bodies and local bindings work.
    const factory = new Function(scopes + "return function(" + args.join(",") +
      "\n) {\n" + body + "\n};" + "}".repeat(extensions.length));
    return factory.call(extensions);
  };

  // Node returns a Promise of a memory estimate; lumen has no per-context measurement, so hand back
  // a correctly shaped resolved estimate of zero.
  const measureMemory = () =>
    Promise.resolve({ total: { jsMemoryEstimate: 0, jsMemoryRange: [0, 0] } });

  const constants = {
    USE_MAIN_CONTEXT_DEFAULT_LOADER: makeSymbol("vm_dynamic_import_main_context_default"),
    DONT_CONTEXTIFY: makeSymbol("vm_context_no_contextify"),
  };

  return {
    Script,
    compileFunction,
    constants,
    createContext,
    createScript,
    isContext,
    measureMemory,
    runInContext,
    runInNewContext,
    runInThisContext,
  };
  });
}
