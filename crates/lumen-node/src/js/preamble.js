// Capture the raw op namespaces; everything below closes over these. Runs in one IIFE.
"use strict";
const __node = globalThis.__node;
const __os = globalThis.__os;
const __zlib = globalThis.__zlib;
const __bunhash = globalThis.__bunhash;
const __child = globalThis.__child;
const __ffi = globalThis.__ffi;
const __crypto = globalThis.__crypto;
const __password = globalThis.__password;
delete globalThis.__node;
delete globalThis.__os;
delete globalThis.__zlib;
delete globalThis.__bunhash;
delete globalThis.__child;
delete globalThis.__ffi;
delete globalThis.__crypto;
delete globalThis.__password;

// Node's `global` is an alias for the global object.
if (typeof globalThis.global === "undefined") {
  globalThis.global = globalThis;
}

// V8's `Error.captureStackTrace` / `Error.prepareStackTrace` / CallSite API. The engine does not
// implement these (grep confirms: no such symbol), and this preamble runs once — so we define them
// outright rather than guarding on `typeof`. They are pervasive in the Node ecosystem: http-errors
// and depd build Error subclasses with captureStackTrace, and depd reads *structured* frames
// (a `prepareStackTrace` hook receiving CallSite objects it calls `.getFileName()`/`.getLineNumber()`
// on). lumen has no per-frame source info, so we hand back placeholder CallSites — enough that the
// deprecation machinery runs (with a `<lumen>` location) instead of crashing. `.stack` stays a
// normal string when no custom `prepareStackTrace` hook is installed.
Error.stackTraceLimit = 10;
const makeCallSite = (name = null) => ({
  getThis: () => undefined,
  getTypeName: () => null,
  getFunction: () => undefined,
  getFunctionName: () => name,
  getMethodName: () => null,
  getFileName: () => "<lumen>",
  getLineNumber: () => 0,
  getColumnNumber: () => 0,
  getEvalOrigin: () => undefined,
  isToplevel: () => true,
  isEval: () => false,
  isNative: () => false,
  isConstructor: () => false,
  isAsync: () => false,
  toString: () => name || "<lumen>:0:0",
});
// The native accessor owns the default rendering. Interpose only in the Node runtime, so
// plain engine users keep the original Error.prototype.stack and its brand checks.
const nativeStack = Object.getOwnPropertyDescriptor(Error.prototype, "stack");
const isNativeError = Error.isError;
const formattedStacks = new WeakMap();
let preparingStack = false;
Object.defineProperty(Error.prototype, "stack", {
  ...nativeStack,
  get() {
    if (!isNativeError(this)) return nativeStack.get.call(this);
    if (formattedStacks.has(this)) return formattedStacks.get(this);
    if (preparingStack) return nativeStack.get.call(this);
    preparingStack = true;
    try {
      const prepare = Error.prepareStackTrace;
      let result;
      if (typeof prepare === "function") {
        // Use the captured frames, never the name/message getters or the stack of this getter.
        const names = __node.errorFrames(this).split("\n    at ").slice(1);
        const limit = Error.stackTraceLimit;
        const sites = names.slice(0, typeof limit === "number" ? Math.max(0, limit) : 0)
          .map(name => makeCallSite(name === "<anonymous>" ? null : name));
        result = Reflect.apply(prepare, Error, [this, sites]);
      } else {
        result = nativeStack.get.call(this);
      }
      formattedStacks.set(this, result);
      return result;
    } finally {
      preparingStack = false;
    }
  },
});
Error.captureStackTrace = function (target, _ctorOpt) {
  const sites = Array.from({ length: Error.stackTraceLimit || 10 }, () => makeCallSite());
  Object.defineProperty(target, "stack", {
    configurable: true,
    get() {
      const prepare = Error.prepareStackTrace;
      if (typeof prepare === "function") return prepare(target, sites);
      return `${target.name || "Error"}: ${target.message || ""}\n    at <lumen>:0:0`;
    },
    set(value) {
      Object.defineProperty(target, "stack", { value, writable: true, configurable: true });
    },
  });
  return target;
};

// A registry the module system fills in; each builtin registers itself as it is defined.
const __builtins = new Map();

// Internal dependencies still use the full registry. Filter public lookups only.
const __allowedBuiltins = globalThis.__lumenAllowedBuiltins === undefined
  ? null : new Set(globalThis.__lumenAllowedBuiltins.split(","));
delete globalThis.__lumenAllowedBuiltins;
const __allowsBuiltin = name => __allowedBuiltins === null || __allowedBuiltins.has(name);
