// Buffer — a Uint8Array subclass with Node's codec + accessor surface (the common slice of
// it). Encodings: utf8/utf-8, hex, base64, base64url, latin1/binary, ascii.

const B64 = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

function normEncoding(enc) {
  enc = (enc || "utf8").toLowerCase();
  if (enc === "utf-8") return "utf8";
  if (enc === "utf-16le" || enc === "ucs2" || enc === "ucs-2") return "utf16le";
  if (enc === "binary") return "latin1";
  return enc;
}

function bytesFromString(str, enc) {
  enc = normEncoding(enc);
  switch (enc) {
    case "utf8":
      return new TextEncoder().encode(str);
    case "ascii":
    case "latin1": {
      const out = new Uint8Array(str.length);
      for (let i = 0; i < str.length; i++) out[i] = str.charCodeAt(i) & 0xff;
      return out;
    }
    case "hex": {
      const prefix = str.match(/^[0-9a-fA-F]*/)[0];
      const n = prefix.length >>> 1;
      const out = new Uint8Array(n);
      for (let i = 0; i < n; i++) out[i] = parseInt(prefix.substr(i * 2, 2), 16);
      return out;
    }
    case "base64":
    case "base64url":
      return __node.bufferDecodeBase64(str);
    case "utf16le": {
      const out = new Uint8Array(str.length * 2);
      for (let i = 0; i < str.length; i++) {
        const c = str.charCodeAt(i);
        out[i * 2] = c & 0xff;
        out[i * 2 + 1] = c >> 8;
      }
      return out;
    }
    default:
      throw new TypeError(`Unknown encoding: ${enc}`);
  }
}

function stringFromBytes(bytes, enc, start, end) {
  start = start || 0;
  end = end === undefined ? bytes.length : end;
  const view = bytes.subarray(start, end);
  enc = normEncoding(enc);
  switch (enc) {
    case "utf8":
      return new TextDecoder("utf-8", { ignoreBOM: true }).decode(view);
    case "ascii": {
      let s = "";
      for (const b of view) s += String.fromCharCode(b & 0x7f);
      return s;
    }
    case "latin1": {
      let s = "";
      for (const b of view) s += String.fromCharCode(b);
      return s;
    }
    case "hex": {
      let s = "";
      for (const b of view) s += b.toString(16).padStart(2, "0");
      return s;
    }
    case "base64":
    case "base64url": {
      let s = "";
      for (let i = 0; i < view.length; i += 3) {
        const n = (view[i] << 16) | ((view[i + 1] || 0) << 8) | (view[i + 2] || 0);
        s += B64[(n >> 18) & 63] + B64[(n >> 12) & 63];
        s += i + 1 < view.length ? B64[(n >> 6) & 63] : "=";
        s += i + 2 < view.length ? B64[n & 63] : "=";
      }
      if (enc === "base64url") s = s.replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
      return s;
    }
    case "utf16le": {
      let s = "";
      for (let i = 0; i + 1 < view.length; i += 2) s += String.fromCharCode(view[i] | (view[i + 1] << 8));
      return s;
    }
    default:
      throw new TypeError(`Unknown encoding: ${enc}`);
  }
}

function searchBytes(buf, value, offset, encoding, reverse) {
  if (typeof offset === "string") {
    encoding = offset;
    offset = undefined;
  }
  offset = Number(offset);
  if (Number.isNaN(offset)) offset = reverse ? buf.length : 0;
  offset = Math.trunc(offset);
  if (typeof value === "number") {
    const search = reverse ? Uint8Array.prototype.lastIndexOf : Uint8Array.prototype.indexOf;
    return search.call(buf, value & 255, offset);
  }
  if (typeof value === "string") value = bytesFromString(value, encoding);
  if (!(value instanceof Uint8Array)) throw new TypeError("Expected a string, number or Uint8Array");
  if (offset < 0) offset += buf.length;
  if (!value.length) return Math.max(0, Math.min(offset, buf.length));
  const last = buf.length - value.length;
  const step = normEncoding(encoding) === "utf16le" ? 2 : 1;
  let i = reverse ? Math.min(offset, last) : Math.max(offset, 0);
  i = Math.floor(i / step) * step;
  for (; i >= 0 && i <= last; i += reverse ? -step : step) {
    let j = 0;
    while (j < value.length && buf[i + j] === value[j]) j++;
    if (j === value.length) return i;
  }
  return -1;
}

function fillError(ErrorType, code, message) {
  return Object.assign(new ErrorType(message), { code });
}

function fillIndex(value, name, max) {
  if (typeof value !== "number") {
    throw fillError(TypeError, "ERR_INVALID_ARG_TYPE", `The "${name}" argument must be of type number. Received ${value === null ? "null" : `type ${typeof value}`}`);
  }
  if (!Number.isInteger(value) || value < 0 || value > max) {
    throw fillError(RangeError, "ERR_OUT_OF_RANGE", `The value of "${name}" is out of range. It must be an integer >= 0 && <= ${max}. Received ${value}`);
  }
  return value;
}

const typedArrayPrototype = Object.getPrototypeOf(Uint8Array.prototype);
const typedArrayTag = Object.getOwnPropertyDescriptor(typedArrayPrototype, Symbol.toStringTag).get;
const [typedArrayBounds, dataViewBounds] = [typedArrayPrototype, DataView.prototype].map((prototype) =>
  ["buffer", "byteOffset", "byteLength"].map((key) => Object.getOwnPropertyDescriptor(prototype, key).get));

// The bytes a view really covers. Its own properties can shadow `byteOffset` and the others, which would move the
// range elsewhere in the backing store, so this asks the built-in getters.
function bytesOfView(view) {
  const bounds = typedArrayTag.call(view) === undefined ? dataViewBounds : typedArrayBounds;
  const [buffer, byteOffset, byteLength] = bounds.map((getter) => getter.call(view));
  return new Uint8Array(buffer, byteOffset, byteLength);
}

// fill(value[, offset[, end]][, encoding]): repeat a byte, an encoded string or a byte view.
function fillBytes(buf, value, offset, end, encoding) {
  if (typeof value === "string") {
    if (offset === undefined || typeof offset === "string") {
      encoding = offset;
      offset = undefined;
    } else if (typeof end === "string") {
      encoding = end;
      end = undefined;
    }
    if (encoding != null && typeof encoding !== "string") {
      throw fillError(TypeError, "ERR_INVALID_ARG_TYPE", `The "encoding" argument must be of type string. Received type ${typeof encoding}`);
    }
    if (encoding && !Buffer.isEncoding(encoding)) {
      throw fillError(TypeError, "ERR_UNKNOWN_ENCODING", `Unknown encoding: ${encoding}`);
    }
  }
  // Without an offset the whole buffer is filled, whatever `end` is.
  if (offset === undefined) {
    offset = 0;
    end = buf.length;
  } else {
    offset = fillIndex(offset, "offset", Number.MAX_SAFE_INTEGER);
    end = end === undefined ? buf.length : fillIndex(end, "end", buf.length);
  }
  if (offset >= end) return buf;
  const bytes = bytesOfView(buf);
  if (end > bytes.length) {
    throw fillError(RangeError, "ERR_BUFFER_OUT_OF_BOUNDS", "Attempt to access memory outside buffer bounds");
  }

  let pattern;
  if (typeof value === "string" && value !== "") pattern = bytesFromString(value, encoding);
  else if (ArrayBuffer.isView(value)) pattern = bytesOfView(value);
  if (pattern === undefined || pattern.length === 1) {
    const byte = pattern ? pattern[0] : value & 0xff;
    bytes.fill(byte, offset, end);
    return buf;
  }
  if (pattern.length === 0) {
    throw fillError(TypeError, "ERR_INVALID_ARG_VALUE", `The argument 'value' is invalid. Received ${typeof value === "string" ? `'${value}'` : "an empty view"}`);
  }
  // Write the pattern once, then keep doubling the filled part.
  const target = bytes.subarray(offset, end);
  target.set(pattern.subarray(0, target.length));
  for (let done = pattern.length; done < target.length; done *= 2) {
    target.set(target.subarray(0, Math.min(done, target.length - done)), done);
  }
  return buf;
}

// Node's "Received ..." suffix for argument type errors.
function describeReceived(value) {
  if (value == null) return String(value);
  if (typeof value === "function") return `function ${value.name}`;
  if (typeof value === "object") {
    const name = value.constructor?.name;
    return name ? `an instance of ${name}` : "[Object: null prototype] {}";
  }
  let text = String(value);
  if (typeof value === "bigint") text += "n";
  if (typeof value === "string") {
    if (text.length > 28) text = `${text.slice(0, 25)}...`;
    text = text.includes("'") ? JSON.stringify(text) : `'${text}'`;
  }
  return `type ${typeof value} (${text})`;
}

function rangeError(name, range, value) {
  let text = String(value);
  // Node groups the digits of integers past 2 ** 32.
  if (typeof value === "bigint" ? value > 0x100000000n || value < -0x100000000n : Number.isInteger(value) && Math.abs(value) > 2 ** 32) {
    if (/^-?\d+$/.test(text)) text = text.replace(/\B(?=(\d{3})+$)/g, "_");
  }
  if (typeof value === "bigint") text += "n";
  return fillError(RangeError, "ERR_OUT_OF_RANGE", `The value of "${name}" is out of range. It must be ${range}. Received ${text}`);
}

function numberTypeError(value, name) {
  return fillError(TypeError, "ERR_INVALID_ARG_TYPE", `The "${name}" argument must be of type number. Received ${describeReceived(value)}`);
}

// The fixed-width accessors test the common case inline and call this only when a byte is missing,
// because an extra call per access costs more than the access itself.
// Reject an offset that does not leave `size` bytes in `buf`.
function checkOffset(buf, offset, size) {
  const max = buf.length - size;
  if (typeof offset !== "number") throw numberTypeError(offset, "offset");
  if (offset >= 0 && offset <= max && offset % 1 === 0) return;
  if (Math.floor(offset) !== offset) throw rangeError("offset", "an integer", offset);
  if (max < 0) throw fillError(RangeError, "ERR_BUFFER_OUT_OF_BOUNDS", "Attempt to access memory outside buffer bounds");
  throw rangeError("offset", `>= 0 and <= ${max}`, offset);
}

function checkByteLength(byteLength) {
  if (typeof byteLength !== "number") throw numberTypeError(byteLength, "byteLength");
  if (Math.floor(byteLength) !== byteLength) throw rangeError("byteLength", "an integer", byteLength);
  if (byteLength < 1 || byteLength > 6) throw rangeError("byteLength", ">= 1 and <= 6", byteLength);
}

// Reject a value that `size` bytes cannot hold. NaN passes and is stored as zero.
function checkInteger(value, size, signed) {
  const min = signed ? -(2 ** (size * 8 - 1)) : 0;
  const max = 2 ** (signed ? size * 8 - 1 : size * 8) - 1;
  if (!(value < min || value > max)) return;
  const bits = size * 8;
  const range = size <= 4 ? `>= ${min} and <= ${max}`
    : signed ? `>= -(2 ** ${bits - 1}) and < 2 ** ${bits - 1}` : `>= 0 and < 2 ** ${bits}`;
  throw rangeError("value", range, value);
}

function readUnsigned(buf, offset, size, little) {
  let value = 0;
  for (let i = 0; i < size; i++) value = value * 256 + buf[little ? offset + size - 1 - i : offset + i];
  return value;
}

function readVariable(buf, offset, byteLength, little, signed) {
  if (offset === undefined) throw numberTypeError(offset, "offset");
  checkByteLength(byteLength);
  checkOffset(buf, offset, byteLength);
  const value = readUnsigned(buf, offset, byteLength, little);
  return signed && value >= 2 ** (byteLength * 8 - 1) ? value - 2 ** (byteLength * 8) : value;
}

function writeInteger(buf, value, offset, size, little, signed) {
  value = +value;
  // Node checks a one-byte write's offset type before its value.
  if (size === 1 && typeof offset !== "number") throw numberTypeError(offset, "offset");
  checkInteger(value, size, signed);
  checkOffset(buf, offset, size);
  let rest = Math.trunc(value) || 0;
  for (let i = 0; i < size; i++) {
    buf[little ? offset + i : offset + size - 1 - i] = rest;
    rest = Math.floor(rest / 256);
  }
  return offset + size;
}

function writeVariable(buf, value, offset, byteLength, little, signed) {
  checkByteLength(byteLength);
  return writeInteger(buf, value, offset, byteLength, little, signed);
}

function readBigInteger(buf, offset, little, signed) {
  checkOffset(buf, offset, 8);
  const high = BigInt(readUnsigned(buf, little ? offset + 4 : offset, 4, little));
  const low = BigInt(readUnsigned(buf, little ? offset : offset + 4, 4, little));
  const value = (high << 32n) + low;
  return signed ? BigInt.asIntN(64, value) : value;
}

function writeBigInteger(buf, value, offset, little, signed) {
  const min = signed ? -(2n ** 63n) : 0n;
  const max = signed ? 2n ** 63n - 1n : 2n ** 64n - 1n;
  if (value > max || value < min) {
    throw rangeError("value", signed ? ">= -(2n ** 63n) and < 2n ** 63n" : ">= 0n and < 2n ** 64n", value);
  }
  // Node reports a bad offset before a value that is not a BigInt.
  checkOffset(buf, offset, 8);
  // Mixing in a value that is not a BigInt throws a TypeError here, before anything is written.
  const low = Number(value & 0xffffffffn);
  const high = Number((value >> 32n) & 0xffffffffn);
  for (let i = 0; i < 4; i++) {
    buf[little ? offset + i : offset + 7 - i] = low >>> (i * 8);
    buf[little ? offset + 4 + i : offset + 3 - i] = high >>> (i * 8);
  }
  return offset + 8;
}

const floatBytes = new Uint8Array(8);
const floatView = new DataView(floatBytes.buffer);

function readFloating(buf, offset, size, little) {
  checkOffset(buf, offset, size);
  for (let i = 0; i < size; i++) floatBytes[i] = buf[offset + i];
  return size === 4 ? floatView.getFloat32(0, little) : floatView.getFloat64(0, little);
}

function writeFloating(buf, value, offset, size, little) {
  value = +value;
  checkOffset(buf, offset, size);
  if (size === 4) floatView.setFloat32(0, value, little);
  else floatView.setFloat64(0, value, little);
  for (let i = 0; i < size; i++) buf[offset + i] = floatBytes[i];
  return offset + size;
}

// copy() rounds its bounds down and treats NaN and the infinities as zero.
function copyBound(value, name) {
  value = +value;
  value = Number.isFinite(value) ? Math.floor(value) : 0;
  if (value < 0) throw rangeError(name, ">= 0", value);
  return value;
}

function copyBytes(source, target, targetStart, sourceStart, sourceEnd) {
  for (const [value, name] of [[source, "source"], [target, "target"]]) {
    if (name === "source" ? value instanceof Uint8Array : ArrayBuffer.isView(value)) continue;
    throw fillError(TypeError, "ERR_INVALID_ARG_TYPE", `The "${name}" argument must be an instance of Buffer or Uint8Array. Received ${describeReceived(value)}`);
  }
  targetStart = targetStart === undefined ? 0 : copyBound(targetStart, "targetStart");
  if (sourceStart === undefined) sourceStart = 0;
  else {
    sourceStart = +sourceStart;
    sourceStart = Number.isFinite(sourceStart) ? Math.floor(sourceStart) : 0;
    if (sourceStart < 0 || sourceStart > source.length) {
      throw rangeError("sourceStart", `>= 0 && <= ${source.length}`, sourceStart);
    }
  }
  sourceEnd = sourceEnd === undefined ? source.length : copyBound(sourceEnd, "sourceEnd");
  const count = Math.min(sourceEnd - sourceStart, source.length - sourceStart, target.byteLength - targetStart);
  if (count <= 0) return 0;
  // set() copies through a temporary when both ranges share a backing store.
  bytesOfView(target).set(bytesOfView(source).subarray(sourceStart, sourceStart + count), targetStart);
  return count;
}

function swapBytes(buf, size) {
  if (buf.length % size !== 0) {
    throw fillError(RangeError, "ERR_INVALID_BUFFER_SIZE", `Buffer size must be a multiple of ${size * 8}-bits`);
  }
  for (let start = 0; start < buf.length; start += size) {
    for (let i = start, j = start + size - 1; i < j; i++, j--) {
      const byte = buf[i];
      buf[i] = buf[j];
      buf[j] = byte;
    }
  }
  return buf;
}

const arrayBufferByteLength = Object.getOwnPropertyDescriptor(ArrayBuffer.prototype, "byteLength")?.get;
function arrayBufferLength(value) {
  if (typeof value !== "object" || value === null || !arrayBufferByteLength) return -1;
  try {
    return arrayBufferByteLength.call(value);
  } catch {
    return -1;
  }
}

class Buffer extends Uint8Array {
  static from(value, encOrOffset, length) {
    if (typeof value === "string") return new Buffer(bytesFromString(value, encOrOffset));
    const byteLength = arrayBufferLength(value);
    if (byteLength >= 0) {
      let offset = encOrOffset === undefined ? 0 : Number(encOrOffset);
      if (Number.isNaN(offset)) offset = 0;
      else offset = Math.trunc(offset);
      if (offset < 0 || offset > byteLength) {
        throw fillError(RangeError, "ERR_BUFFER_OUT_OF_BOUNDS", '"offset" is outside of buffer bounds');
      }
      if (length === undefined) return new Buffer(value, offset);
      let len = Number(length);
      if (Number.isNaN(len)) len = 0;
      else len = Math.trunc(len);
      if (len < 0 || len > byteLength - offset) {
        throw fillError(RangeError, "ERR_BUFFER_OUT_OF_BOUNDS", '"length" is outside of buffer bounds');
      }
      return new Buffer(value, offset, len);
    }
    if (ArrayBuffer.isView(value)) return new Buffer(new Uint8Array(value));
    if (Array.isArray(value) || (value && typeof value.length === "number")) {
      const b = new Buffer(value.length);
      for (let i = 0; i < value.length; i++) b[i] = value[i] & 0xff;
      return b;
    }
    throw new TypeError("Buffer.from: unsupported value");
  }
  static alloc(size, fill, enc) {
    const b = new Buffer(size);
    return fill === undefined || fill === 0 || b.length === 0 ? b : fillBytes(b, fill, 0, b.length, enc);
  }
  static allocUnsafe(size) {
    return new Buffer(size);
  }
  // Node distinguishes allocUnsafeSlow (un-pooled) from allocUnsafe; we don't pool, so they are
  // the same. Its presence also matters for feature-detection: safe-buffer only passes the real
  // Buffer through when all four of from/alloc/allocUnsafe/allocUnsafeSlow exist.
  static allocUnsafeSlow(size) {
    return new Buffer(size);
  }
  static isBuffer(x) {
    return x instanceof Buffer;
  }
  static isEncoding(enc) {
    return typeof enc === "string" && ["utf8", "utf-8", "hex", "base64", "base64url", "latin1", "binary", "ascii", "ucs2", "ucs-2", "utf16le", "utf-16le"].includes(enc.toLowerCase());
  }
  static compare(a, b) {
    if (!Buffer.isBuffer(a) || !Buffer.isBuffer(b)) throw new TypeError("Arguments must be Buffers");
    const len = Math.min(a.length, b.length);
    for (let i = 0; i < len; i++) {
      if (a[i] !== b[i]) return a[i] < b[i] ? -1 : 1;
    }
    return a.length === b.length ? 0 : a.length < b.length ? -1 : 1;
  }
  static byteLength(str, enc) {
    if (typeof str !== "string") return str.byteLength ?? str.length ?? 0;
    if (normEncoding(enc) === "hex") return str.length >>> 1;
    return bytesFromString(str, enc).length;
  }
  static concat(list, totalLength) {
    if (totalLength === undefined) {
      totalLength = 0;
      for (const b of list) totalLength += b.length;
    }
    const out = new Buffer(totalLength);
    let offset = 0;
    for (const b of list) {
      if (offset >= totalLength) break;
      out.set(b.subarray(0, Math.min(b.length, totalLength - offset)), offset);
      offset += b.length;
    }
    return out;
  }
  toString(enc, start, end) {
    return stringFromBytes(this, enc, start, end);
  }
  write(string, offset, length, enc) {
    if (typeof offset === "string") {
      enc = offset;
      offset = 0;
      length = this.length;
    } else if (typeof length === "string") {
      enc = length;
      length = this.length - offset;
    }
    offset = offset || 0;
    const src = bytesFromString(string, enc);
    const n = Math.min(src.length, length === undefined ? this.length - offset : length, this.length - offset);
    this.set(src.subarray(0, n), offset);
    return n;
  }
  slice(start, end) {
    return this.subarray(start, end);
  }
  fill(value, offset, end, encoding) {
    return fillBytes(this, value, offset, end, encoding);
  }
  indexOf(value, offset, encoding) {
    return searchBytes(this, value, offset, encoding, false);
  }
  lastIndexOf(value, offset, encoding) {
    return searchBytes(this, value, offset, encoding, true);
  }
  includes(value, offset, encoding) {
    return this.indexOf(value, offset, encoding) !== -1;
  }
  equals(other) {
    if (!(other instanceof Uint8Array) || other.length !== this.length) return false;
    for (let i = 0; i < this.length; i++) if (this[i] !== other[i]) return false;
    return true;
  }
  compare(other) {
    const n = Math.min(this.length, other.length);
    for (let i = 0; i < n; i++) {
      if (this[i] !== other[i]) return this[i] < other[i] ? -1 : 1;
    }
    return this.length === other.length ? 0 : this.length < other.length ? -1 : 1;
  }
  toJSON() {
    return { type: "Buffer", data: Array.from(this) };
  }
  copy(target, targetStart, sourceStart, sourceEnd) {
    return copyBytes(this, target, targetStart, sourceStart, sourceEnd);
  }
  swap16() {
    return swapBytes(this, 2);
  }
  swap32() {
    return swapBytes(this, 4);
  }
  swap64() {
    return swapBytes(this, 8);
  }
  readUInt8(offset = 0) {
    if (typeof offset !== "number" || this[offset] === undefined) checkOffset(this, offset, 1);
    return this[offset];
  }
  readUInt16LE(offset = 0) {
    if (typeof offset !== "number" || this[offset] === undefined || this[offset + 1] === undefined) checkOffset(this, offset, 2);
    return this[offset] | (this[offset + 1] << 8);
  }
  readUInt16BE(offset = 0) {
    if (typeof offset !== "number" || this[offset] === undefined || this[offset + 1] === undefined) checkOffset(this, offset, 2);
    return (this[offset] << 8) | this[offset + 1];
  }
  readUInt32LE(offset = 0) {
    if (typeof offset !== "number" || this[offset] === undefined || this[offset + 3] === undefined) checkOffset(this, offset, 4);
    return (this[offset] | (this[offset + 1] << 8) | (this[offset + 2] << 16) | (this[offset + 3] << 24)) >>> 0;
  }
  readUInt32BE(offset = 0) {
    if (typeof offset !== "number" || this[offset] === undefined || this[offset + 3] === undefined) checkOffset(this, offset, 4);
    return ((this[offset] << 24) | (this[offset + 1] << 16) | (this[offset + 2] << 8) | this[offset + 3]) >>> 0;
  }
  readInt8(offset = 0) {
    if (typeof offset !== "number" || this[offset] === undefined) checkOffset(this, offset, 1);
    return (this[offset] << 24) >> 24;
  }
  readInt16LE(offset = 0) {
    if (typeof offset !== "number" || this[offset] === undefined || this[offset + 1] === undefined) checkOffset(this, offset, 2);
    return ((this[offset] | (this[offset + 1] << 8)) << 16) >> 16;
  }
  readInt16BE(offset = 0) {
    if (typeof offset !== "number" || this[offset] === undefined || this[offset + 1] === undefined) checkOffset(this, offset, 2);
    return (((this[offset] << 8) | this[offset + 1]) << 16) >> 16;
  }
  readInt32LE(offset = 0) {
    if (typeof offset !== "number" || this[offset] === undefined || this[offset + 3] === undefined) checkOffset(this, offset, 4);
    return this[offset] | (this[offset + 1] << 8) | (this[offset + 2] << 16) | (this[offset + 3] << 24);
  }
  readInt32BE(offset = 0) {
    if (typeof offset !== "number" || this[offset] === undefined || this[offset + 3] === undefined) checkOffset(this, offset, 4);
    return (this[offset] << 24) | (this[offset + 1] << 16) | (this[offset + 2] << 8) | this[offset + 3];
  }
  readUIntLE(offset, byteLength) {
    return readVariable(this, offset, byteLength, true, false);
  }
  writeUIntLE(value, offset, byteLength) {
    return writeVariable(this, value, offset, byteLength, true, false);
  }
  readBigUInt64LE(offset = 0) {
    return readBigInteger(this, offset, true, false);
  }
  writeBigUInt64LE(value, offset = 0) {
    return writeBigInteger(this, value, offset, true, false);
  }
  writeUInt16LE(value, offset = 0) {
    value = +value;
    if (!(value >= 0 && value <= 0xffff) || typeof offset !== "number" || this[offset] === undefined || this[offset + 1] === undefined) {
      return writeInteger(this, value, offset, 2, true, false);
    }
    this[offset] = value;
    this[offset + 1] = value >>> 8;
    return offset + 2;
  }
  writeUInt32LE(value, offset = 0) {
    value = +value;
    if (!(value >= 0 && value <= 0xffffffff) || typeof offset !== "number" || this[offset] === undefined || this[offset + 3] === undefined) {
      return writeInteger(this, value, offset, 4, true, false);
    }
    this[offset] = value;
    this[offset + 1] = value >>> 8;
    this[offset + 2] = value >>> 16;
    this[offset + 3] = value >>> 24;
    return offset + 4;
  }
  readUIntBE(offset, byteLength) {
    return readVariable(this, offset, byteLength, false, false);
  }
  writeUIntBE(value, offset, byteLength) {
    return writeVariable(this, value, offset, byteLength, false, false);
  }
  readBigUInt64BE(offset = 0) {
    return readBigInteger(this, offset, false, false);
  }
  writeBigUInt64BE(value, offset = 0) {
    return writeBigInteger(this, value, offset, false, false);
  }
  writeUInt16BE(value, offset = 0) {
    value = +value;
    if (!(value >= 0 && value <= 0xffff) || typeof offset !== "number" || this[offset] === undefined || this[offset + 1] === undefined) {
      return writeInteger(this, value, offset, 2, false, false);
    }
    this[offset + 1] = value;
    this[offset] = value >>> 8;
    return offset + 2;
  }
  writeUInt32BE(value, offset = 0) {
    value = +value;
    if (!(value >= 0 && value <= 0xffffffff) || typeof offset !== "number" || this[offset] === undefined || this[offset + 3] === undefined) {
      return writeInteger(this, value, offset, 4, false, false);
    }
    this[offset + 3] = value;
    this[offset + 2] = value >>> 8;
    this[offset + 1] = value >>> 16;
    this[offset] = value >>> 24;
    return offset + 4;
  }
  writeUInt8(value, offset = 0) {
    value = +value;
    if (!(value >= 0 && value <= 255) || typeof offset !== "number" || this[offset] === undefined) {
      return writeInteger(this, value, offset, 1, true, false);
    }
    this[offset] = value;
    return offset + 1;
  }
  readIntLE(offset, byteLength) {
    return readVariable(this, offset, byteLength, true, true);
  }
  writeIntLE(value, offset, byteLength) {
    return writeVariable(this, value, offset, byteLength, true, true);
  }
  readBigInt64LE(offset = 0) {
    return readBigInteger(this, offset, true, true);
  }
  writeBigInt64LE(value, offset = 0) {
    return writeBigInteger(this, value, offset, true, true);
  }
  writeInt16LE(value, offset = 0) {
    value = +value;
    if (!(value >= -32768 && value <= 0x7fff) || typeof offset !== "number" || this[offset] === undefined || this[offset + 1] === undefined) {
      return writeInteger(this, value, offset, 2, true, true);
    }
    this[offset] = value;
    this[offset + 1] = value >>> 8;
    return offset + 2;
  }
  writeInt32LE(value, offset = 0) {
    value = +value;
    if (!(value >= -0x80000000 && value <= 0x7fffffff) || typeof offset !== "number" || this[offset] === undefined || this[offset + 3] === undefined) {
      return writeInteger(this, value, offset, 4, true, true);
    }
    this[offset] = value;
    this[offset + 1] = value >>> 8;
    this[offset + 2] = value >>> 16;
    this[offset + 3] = value >>> 24;
    return offset + 4;
  }
  readIntBE(offset, byteLength) {
    return readVariable(this, offset, byteLength, false, true);
  }
  writeIntBE(value, offset, byteLength) {
    return writeVariable(this, value, offset, byteLength, false, true);
  }
  readBigInt64BE(offset = 0) {
    return readBigInteger(this, offset, false, true);
  }
  writeBigInt64BE(value, offset = 0) {
    return writeBigInteger(this, value, offset, false, true);
  }
  writeInt16BE(value, offset = 0) {
    value = +value;
    if (!(value >= -32768 && value <= 0x7fff) || typeof offset !== "number" || this[offset] === undefined || this[offset + 1] === undefined) {
      return writeInteger(this, value, offset, 2, false, true);
    }
    this[offset + 1] = value;
    this[offset] = value >>> 8;
    return offset + 2;
  }
  writeInt32BE(value, offset = 0) {
    value = +value;
    if (!(value >= -0x80000000 && value <= 0x7fffffff) || typeof offset !== "number" || this[offset] === undefined || this[offset + 3] === undefined) {
      return writeInteger(this, value, offset, 4, false, true);
    }
    this[offset + 3] = value;
    this[offset + 2] = value >>> 8;
    this[offset + 1] = value >>> 16;
    this[offset] = value >>> 24;
    return offset + 4;
  }
  writeInt8(value, offset = 0) {
    value = +value;
    if (!(value >= -128 && value <= 127) || typeof offset !== "number" || this[offset] === undefined) {
      return writeInteger(this, value, offset, 1, true, true);
    }
    this[offset] = value;
    return offset + 1;
  }
  readFloatLE(offset = 0) {
    return readFloating(this, offset, 4, true);
  }
  writeFloatLE(value, offset = 0) {
    return writeFloating(this, value, offset, 4, true);
  }
  readFloatBE(offset = 0) {
    return readFloating(this, offset, 4, false);
  }
  writeFloatBE(value, offset = 0) {
    return writeFloating(this, value, offset, 4, false);
  }
  readDoubleLE(offset = 0) {
    return readFloating(this, offset, 8, true);
  }
  writeDoubleLE(value, offset = 0) {
    return writeFloating(this, value, offset, 8, true);
  }
  readDoubleBE(offset = 0) {
    return readFloating(this, offset, 8, false);
  }
  writeDoubleBE(value, offset = 0) {
    return writeFloating(this, value, offset, 8, false);
  }
}

// Node also spells every unsigned accessor with a lowercase "int", as in readUint8.
for (const name of Object.getOwnPropertyNames(Buffer.prototype)) {
  if (!/^(read|write)(Big)?UInt/.test(name)) continue;
  Object.defineProperty(Buffer.prototype, name.replace("UInt", "Uint"), {
    value: Buffer.prototype[name], writable: true, configurable: true,
  });
}

// Node deprecated SlowBuffer (it used to return an un-pooled Buffer); we never pool, so it is just
// an un-pooled allocation.
function SlowBuffer(length) {
  return Buffer.allocUnsafeSlow(length);
}

// Coerce the ArrayBuffer/TypedArray/DataView inputs that isAscii/isUtf8 accept into a byte view,
// throwing Node's ERR_INVALID_ARG_TYPE for anything else (notably strings, which Node rejects).
function bytesOf(input, name) {
  if (input instanceof ArrayBuffer) return new Uint8Array(input);
  if (ArrayBuffer.isView(input)) return new Uint8Array(input.buffer, input.byteOffset, input.byteLength);
  const err = new TypeError(
    `The "${name}" argument must be an instance of ArrayBuffer, Buffer, TypedArray, or DataView. Received ${typeof input}`,
  );
  err.code = "ERR_INVALID_ARG_TYPE";
  throw err;
}

function isAscii(input) {
  const b = bytesOf(input, "input");
  for (let i = 0; i < b.length; i++) if (b[i] > 0x7f) return false;
  return true;
}

// A real UTF-8 validator: walks the byte stream, rejecting overlong forms, surrogate code points,
// out-of-range code points, and truncated/misaligned continuation bytes.
function isUtf8(input) {
  const b = bytesOf(input, "input");
  const n = b.length;
  let i = 0;
  while (i < n) {
    const c = b[i];
    if (c < 0x80) { i++; continue; }
    let extra, min, cp;
    if ((c & 0xe0) === 0xc0) { extra = 1; min = 0x80; cp = c & 0x1f; }
    else if ((c & 0xf0) === 0xe0) { extra = 2; min = 0x800; cp = c & 0x0f; }
    else if ((c & 0xf8) === 0xf0) { extra = 3; min = 0x10000; cp = c & 0x07; }
    else return false;
    if (i + extra >= n) return false;
    for (let j = 1; j <= extra; j++) {
      const cc = b[i + j];
      if ((cc & 0xc0) !== 0x80) return false;
      cp = (cp << 6) | (cc & 0x3f);
    }
    if (cp < min || cp > 0x10ffff || (cp >= 0xd800 && cp <= 0xdfff)) return false;
    i += extra + 1;
  }
  return true;
}

// Re-encode bytes from one encoding to another by round-tripping through a JS string. Covers every
// pair the Buffer codec already supports; unknown encodings throw a Node-shaped ERR_UNKNOWN_ENCODING
// (Node itself surfaces an ICU error here, but an explicit unknown-encoding throw is the honest
// signal on an engine without ICU's transcoder).
function transcode(source, fromEnc, toEnc) {
  if (!ArrayBuffer.isView(source) && !(source instanceof ArrayBuffer)) {
    const err = new TypeError('The "source" argument must be an instance of Buffer or Uint8Array.');
    err.code = "ERR_INVALID_ARG_TYPE";
    throw err;
  }
  for (const enc of [fromEnc, toEnc]) {
    if (!Buffer.isEncoding(enc)) {
      const err = new Error(`Unknown encoding: ${enc}`);
      err.code = "ERR_UNKNOWN_ENCODING";
      throw err;
    }
  }
  const bytes =
    source instanceof ArrayBuffer
      ? new Uint8Array(source)
      : new Uint8Array(source.buffer, source.byteOffset, source.byteLength);
  if (normEncoding(fromEnc) === "ascii") {
    const target = normEncoding(toEnc);
    if (target === "latin1" || target === "ascii") {
      const out = new Buffer(bytes.length);
      for (let i = 0; i < bytes.length; i++) out[i] = bytes[i] > 0x7f ? 0x3f : bytes[i];
      return out;
    }
    if (target === "utf8") {
      const out = [];
      for (let i = 0; i < bytes.length; i++) {
        const b = bytes[i];
        if (b > 0x7f) out.push(0xef, 0xbf, 0xbd);
        else out.push(b);
      }
      return new Buffer(out);
    }
    if (target === "utf16le") {
      const out = new Buffer(bytes.length * 2);
      for (let i = 0; i < bytes.length; i++) {
        out[i * 2] = bytes[i];
        out[i * 2 + 1] = 0;
      }
      return out;
    }
  }
  return new Buffer(bytesFromString(stringFromBytes(bytes, fromEnc), toEnc));
}

const resolveObjectURL = URL[Symbol.for("lumen.resolveObjectURL")];

const kMaxLength = 9007199254740991;
const kStringMaxLength = 536870888;

globalThis.Buffer = Buffer;
__builtins.set("buffer", {
  Buffer,
  SlowBuffer,
  // Node exposes MAX_LENGTH/MAX_STRING_LENGTH here too (mirrors the k* aliases below).
  constants: { MAX_LENGTH: kMaxLength, MAX_STRING_LENGTH: kStringMaxLength },
  kMaxLength,
  kStringMaxLength,
  INSPECT_MAX_BYTES: 50,
  // Reuse the web globals by identity rather than redefining them (lumen-web installs these).
  atob: globalThis.atob,
  btoa: globalThis.btoa,
  Blob: globalThis.Blob,
  File: globalThis.File,
  isAscii,
  isUtf8,
  transcode,
  resolveObjectURL,
});
