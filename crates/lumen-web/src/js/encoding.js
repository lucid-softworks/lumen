// TextEncoder/TextDecoder over the native utf-8 ops, base64 globals, structuredClone.

const encoderTypedArray = Object.getPrototypeOf(Uint8Array.prototype);
const encoderTypeTag = Object.getOwnPropertyDescriptor(encoderTypedArray, Symbol.toStringTag).get;
const encoderByteLength = Object.getOwnPropertyDescriptor(encoderTypedArray, "byteLength").get;
const encoderSet = encoderTypedArray.set;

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
    let room;
    try {
      room = encoderTypeTag.call(dest) === "Uint8Array" ? encoderByteLength.call(dest) : undefined;
    } catch {}
    if (room === undefined) {
      throw Object.assign(new TypeError('The "dest" argument must be an instance of Uint8Array'), {
        code: "ERR_INVALID_ARG_TYPE",
      });
    }
    // A UTF-16 code unit takes at least one byte, so the rest of a long text can't fit.
    const bytes = __encoding.encode(src.length > room ? src.slice(0, room + 1) : src);
    let written = bytes.length;
    let read = src.length;
    if (written > room) {
      // Stop before the first character that doesn't fit as a whole.
      written = room;
      while ((bytes[written] & 0xc0) === 0x80) written--;
      read = 0;
      for (let i = 0; i < written; i++) {
        // Four bytes stand for a surrogate pair, which is two code units.
        if ((bytes[i] & 0xc0) !== 0x80) read += bytes[i] >= 0xf0 ? 2 : 1;
      }
    }
    encoderSet.call(dest, written === bytes.length ? bytes : bytes.subarray(0, written));
    return { read, written };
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

const B64_ALPHABET = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

function btoa(data) {
  const s = String(data);
  let out = "";
  for (let i = 0; i < s.length; i += 3) {
    const cs = [s.charCodeAt(i), s.charCodeAt(i + 1), s.charCodeAt(i + 2)];
    if (cs[0] > 255 || cs[1] > 255 || cs[2] > 255) {
      throw new DOMException("btoa: character beyond latin1 range", "InvalidCharacterError");
    }
    const n = (cs[0] << 16) | ((cs[1] || 0) << 8) | (cs[2] || 0);
    out += B64_ALPHABET[(n >> 18) & 63];
    out += B64_ALPHABET[(n >> 12) & 63];
    out += i + 1 < s.length ? B64_ALPHABET[(n >> 6) & 63] : "=";
    out += i + 2 < s.length ? B64_ALPHABET[n & 63] : "=";
  }
  return out;
}

function atob(data) {
  let s = String(data).replace(/[\t\n\f\r ]/g, "");
  if (s.length % 4 === 0) s = s.replace(/==?$/, "");
  if (/[^A-Za-z0-9+/]/.test(s)) {
    throw new DOMException("Invalid character", "InvalidCharacterError");
  }
  if (s.length % 4 === 1) {
    throw new DOMException("The string to be decoded is not correctly encoded.", "InvalidCharacterError");
  }
  let out = "";
  for (let i = 0; i < s.length; i += 4) {
    const bits = [0, 1, 2, 3].map((j) =>
      j + i < s.length ? B64_ALPHABET.indexOf(s[i + j]) : 0
    );
    const n = (bits[0] << 18) | (bits[1] << 12) | (bits[2] << 6) | bits[3];
    out += String.fromCharCode((n >> 16) & 255);
    if (i + 2 < s.length) out += String.fromCharCode((n >> 8) & 255);
    if (i + 3 < s.length) out += String.fromCharCode(n & 255);
  }
  return out;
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
