// TextEncoder/TextDecoder over the native utf-8 ops, base64 globals, structuredClone.

const encoderTypedArray = Object.getPrototypeOf(Uint8Array.prototype);
const encoderTypeTag = Object.getOwnPropertyDescriptor(encoderTypedArray, Symbol.toStringTag).get;

class TextEncoder {
  get encoding() {
    return "utf-8";
  }
  encode(input = "") {
    return __encoding.encode(input);
  }
  encodeInto(src, dest) {
    if (typeof src !== "string") {
      throw Object.assign(new TypeError('The "src" argument must be of type string'), {
        code: "ERR_INVALID_ARG_TYPE",
      });
    }
    if (encoderTypeTag.call(dest) !== "Uint8Array") {
      throw Object.assign(new TypeError('The "dest" argument must be an instance of Uint8Array'), {
        code: "ERR_INVALID_ARG_TYPE",
      });
    }
    return __encoding.encodeInto(src, dest);
  }
}

// An own property on a DataView must not move the decoded range outside the view.
const { apply: decoderApply } = Reflect;
const [dataViewBuffer, dataViewOffset, dataViewLength] = ["buffer", "byteOffset", "byteLength"].map(
  (name) => Object.getOwnPropertyDescriptor(DataView.prototype, name).get,
);

const sharedBufferLength = Object.getOwnPropertyDescriptor(SharedArrayBuffer.prototype, "byteLength").get;
const decoderIsView = ArrayBuffer.isView;

function isSharedArrayBuffer(input) {
  // Check the shared buffer slot independently of the prototype chain.
  try {
    decoderApply(sharedBufferLength, input, []);
    return true;
  } catch {
    return false;
  }
}

class TextDecoder {
  #pending;
  #seen = false;
  constructor(label = "utf-8", options = {}) {
    const l = String(label).toLowerCase();
    if (l !== "utf-8" && l !== "utf8" && l !== "unicode-1-1-utf-8") {
      throw new RangeError(`TextDecoder: unsupported encoding '${label}' (utf-8 only for now)`);
    }
    options = options && typeof options === "object" ? options : {};
    this.encoding = "utf-8";
    this.fatal = !!options.fatal;
    this.ignoreBOM = !!options.ignoreBOM;
  }
  decode(input = new Uint8Array(0), options = {}) {
    const stream = !!options?.stream;
    if (input instanceof ArrayBuffer || (!decoderIsView(input) && isSharedArrayBuffer(input))) {
      input = new Uint8Array(input);
    } else if (input instanceof DataView) {
      input = new Uint8Array(
        decoderApply(dataViewBuffer, input, []),
        decoderApply(dataViewOffset, input, []),
        decoderApply(dataViewLength, input, []),
      );
    }
    const pending = this.#pending;
    const seen = this.#seen;
    this.#pending = undefined;
    // Decoding throws on a fatal error, which does not restart a stream that has produced text.
    this.#seen = stream && seen;
    const result = __encoding.decode(input, this.fatal, stream, pending);
    let s = result;
    if (stream) {
      s = result[0];
      this.#pending = result[1];
      this.#seen = seen || s.length > 0;
    }
    if (!seen && !this.ignoreBOM && s.charCodeAt(0) === 0xfeff) s = s.slice(1);
    return s;
  }
}

function btoa(data) {
  const result = __encoding.btoa(String(data));
  if (result === null) {
    throw new DOMException("btoa: character beyond latin1 range", "InvalidCharacterError");
  }
  return result;
}

function atob(data) {
  const result = __encoding.atob(String(data));
  if (result === null) {
    throw new DOMException("Invalid character", "InvalidCharacterError");
  }
  if (result === undefined) {
    throw new DOMException("The string to be decoded is not correctly encoded.", "InvalidCharacterError");
  }
  return result;
}

const transferBuffer = ArrayBuffer.prototype.transfer;
const isDetached = Object.getOwnPropertyDescriptor(ArrayBuffer.prototype, "detached").get;
function validateTransfer(buffer) {
  // The intrinsic checks the internal slot even for a forged prototype or a shadowed getter.
  try {
    if (!isDetached.call(buffer)) return;
  } catch {}
  throw new DOMException("Invalid transferable", "DataCloneError");
}

const objectToString = Object.prototype.toString;
const unboxers = [Boolean, Number, BigInt, String, Symbol].map((c) => c.prototype.valueOf);
// The primitive inside a wrapper object, or undefined for any other object.
function unboxPrimitive(v) {
  // Fast path. Only a toStringTag (BigInt and Symbol wrappers inherit one) can hide a wrapper's tag.
  if (!(Symbol.toStringTag in v) && objectToString.call(v) === "[object Object]") return undefined;
  for (const valueOf of unboxers) {
    // The intrinsic checks the internal slot.
    try { return valueOf.call(v); } catch {}
  }
  return undefined;
}

// An array's own enumerable string keys, or null if they are exactly 0 to length - 1. Index keys
// come first, so in that case the last of `length` keys is length - 1.
function sparseKeys(array) {
  const keys = Object.keys(array);
  const n = keys.length;
  return n === array.length && (n === 0 || keys[n - 1] === String(n - 1)) ? null : keys;
}

function setArrayProperty(array, key, value) {
  if (key in array) {
    Object.defineProperty(array, key, { value, writable: true, enumerable: true, configurable: true });
  } else array[key] = value;
}

// DOMException carries private fields. Reconstruct errors in the web realm,
// then let the native traversal copy their (possibly cyclic) cause.
function cloneError(value) {
  if (value instanceof DOMException) return new DOMException(value.message, value.name);
  const ctor = typeof value.constructor === "function" ? value.constructor : Error;
  const copy = new ctor(value.message);
  copy.name = value.name;
  return copy;
}

function structuredClone(value, options = {}) {
  let transfers;
  for (const buffer of options?.transfer ?? []) {
    validateTransfer(buffer);
    transfers ??= new Set();
    if (transfers.has(buffer)) {
      throw new DOMException("Invalid or duplicate transferable", "DataCloneError");
    }
    transfers.add(buffer);
  }
  // A failed clone must leave all of the sender's buffers attached.
  return __encoding.structuredClone(value, uncloneableObjects, DOMException, cloneError, transfers);
}

globalThis.TextEncoder = TextEncoder;
globalThis.TextDecoder = TextDecoder;
globalThis.btoa = btoa;
globalThis.atob = atob;
globalThis.structuredClone = structuredClone;
