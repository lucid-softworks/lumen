// Capture the raw op namespaces; everything below closes over these. Runs in one IIFE.
"use strict";
// The timer wrappers bootstrap before node:async_hooks.

const legacyPipeErrorPairs = new WeakSet();
// Proxies that stand for a plain object of Node's, so util.inspect does not label them.
const hostProxies = new WeakSet([globalThis.process.env]);
const activeTimerResources = globalThis.__timers.activeResources;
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

// Explicit capture snapshots function names now and formats them when stack is read.
// Reflected frames have no source positions, so keep the fallback location for CallSites.
Error.stackTraceLimit = 10;
const makeCallSite = name => ({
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
  toString: () => name ? `${name} (<lumen>:0:0)` : "<lumen>:0:0",
});
Error.captureStackTrace = function captureStackTrace(target, ctorOpt) {
  const cutoff = typeof ctorOpt === "function" ? ctorOpt : captureStackTrace;
  const limit = Error.stackTraceLimit;
  const sites = typeof limit === "number" ? __node.stackFrameNames(cutoff, limit) : undefined;
  if (sites) {
    for (let i = 0; i < sites.length; i++) sites[i] = makeCallSite(sites[i]);
  }
  Object.defineProperty(target, "stack", {
    configurable: true,
    get() {
      if (!sites) return undefined;
      const prepare = Error.prepareStackTrace;
      if (typeof prepare === "function") return prepare(target, sites);
      const name = target.name || "Error";
      const message = target.message;
      const header = message ? `${name}: ${message}` : name;
      let frames = "";
      for (let i = 0; i < sites.length; i++) frames += `\n    at ${sites[i]}`;
      return header + frames;
    },
    set(value) {
      Object.defineProperty(target, "stack", { value, writable: true, configurable: true });
    },
  });
  return target;
};

__node.enableErrorStackLimits(Error);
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
    const frames = __node.errorFrames(this);
    if (frames === undefined) return undefined;
    preparingStack = true;
    try {
      const prepare = Error.prepareStackTrace;
      let result;
      if (typeof prepare === "function") {
        // Use the captured frames, never the name/message getters or the stack of this getter.
        const sites = frames.map(name => makeCallSite(name));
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

// Errors keep these fields off their enumerable keys, so deep equality has to ask for them.
// The stack is left out because it can differ between otherwise equal errors.
function sameErrorFields(a, b, equal) {
  if (!isNativeError(a) || !isNativeError(b)) return false;
  for (const key of ["message", "name", "cause", "errors"]) {
    if ((key === "cause" || key === "errors") && Object.hasOwn(a, key) !== Object.hasOwn(b, key)) return false;
    if (!equal(a[key], b[key])) return false;
  }
  return true;
}

// Node compares URLs by href, but URLSearchParams only by their enumerable properties.
const { URL: URLClass, URLSearchParams: ParamsClass } = globalThis;
function sameURLValue(a, b) {
  const left = a instanceof URLClass, right = b instanceof URLClass;
  if (left || right) return left && right && a.href === b.href;
  return (a instanceof ParamsClass) === (b instanceof ParamsClass);
}

function bytesEqual(a, b) {
  if (a.byteLength !== b.byteLength) return false;
  for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return false;
  return true;
}

// A shadowed property must not change which bytes belong to a DataView.
const viewBuffer = Object.getOwnPropertyDescriptor(DataView.prototype, "buffer").get;
const viewOffset = Object.getOwnPropertyDescriptor(DataView.prototype, "byteOffset").get;
const viewLength = Object.getOwnPropertyDescriptor(DataView.prototype, "byteLength").get;
function dataViewBytes(value) {
  if (!ArrayBuffer.isView(value)) return;
  let buffer;
  try { buffer = viewBuffer.call(value); } catch { return; } // Typed array.
  return new Uint8Array(buffer, viewOffset.call(value), viewLength.call(value));
}

// The items of a typed array, with floats as their raw bits: two NaN values can have different bits.
const typedArrayGetters = Object.getOwnPropertyDescriptors(Object.getPrototypeOf(Uint8Array.prototype));
const FLOAT_BITS = { Float16Array: Uint16Array, Float32Array: Uint32Array, Float64Array: BigUint64Array };
const typedArrayName = (view) => typedArrayGetters[Symbol.toStringTag].get.call(view);
function typedArrayBits(view) {
  const Bits = FLOAT_BITS[typedArrayName(view)];
  if (!Bits) return view;
  const { buffer, byteOffset, length } = typedArrayGetters;
  return new Bits(buffer.get.call(view), byteOffset.get.call(view), length.get.call(view));
}

// The primitive inside a boxed value. Undefined for anything else, including an object that only
// claims a boxed tag through Symbol.toStringTag. Reads the internal slot, so no `valueOf` runs.
const boxedValue = (v) => __node.boxedPrimitive(v);

// A registry the module system fills in; each builtin registers itself as it is defined.
const __builtins = new Map();
// Private opt-in for transports whose abort signal requires a protocol-specific
// error wrapper. Weak keys do not retain closed streams or expose a public hook.
const transportAbortHandlers = new WeakMap();
// HTTP/2 raw/compat writable queues share a private admission counter.
const http2WriteAdmissions = new WeakMap();
// Actual server-owned compatibility responses may emit finish on a reset.
const http2CompatibilityDestinations = new WeakMap();

// Internal dependencies still use the full registry. Filter public lookups only.
const __builtinAllowlist = globalThis.__lumenAllowedBuiltins;
const __allowedBuiltins = __builtinAllowlist === undefined
  ? null : new Set(__builtinAllowlist.split(","));
delete globalThis.__lumenAllowedBuiltins;
const __allowsBuiltin = name => __allowedBuiltins === null || __allowedBuiltins.has(name);
