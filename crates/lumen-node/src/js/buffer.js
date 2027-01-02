// Buffer — a Uint8Array subclass with Node's codec + accessor surface (the common slice of
// it). Encodings: utf8/utf-8, hex, base64, base64url, latin1/binary, ascii.

const { toHex: bufferToHex, toBase64: bufferToBase64 } = Uint8Array.prototype;

function normEncoding(enc) {
  enc = String(enc || "utf8").toLowerCase();
  if (enc === "utf-8") return "utf8";
  if (enc === "utf-16le" || enc === "ucs2" || enc === "ucs-2") return "utf16le";
  if (enc === "binary") return "latin1";
  return enc;
}

function unknownEncoding(enc) {
  return fillError(TypeError, "ERR_UNKNOWN_ENCODING", `Unknown encoding: ${enc}`);
}

function bytesFromString(str, enc, name = normEncoding(enc)) {
  const bytes = __node.bufferFromString(str, name);
  if (bytes === undefined) throw unknownEncoding(enc);
  return bytes;
}

function stringFromBytes(bytes, enc, start, end) {
  const view = bytes.subarray(start, end);
  const name = normEncoding(enc);
  switch (name) {
    case "hex": return bufferToHex.call(view);
    case "base64": return bufferToBase64.call(view);
    case "base64url": return bufferToBase64.call(view, { alphabet: "base64url", omitPadding: true });
    default: {
      const text = __node.bufferToString(view, name);
      if (text === undefined) throw unknownEncoding(enc);
      return text;
    }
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
  const stringNeedle = typeof value === "string";
  if (!stringNeedle && !isUint8Array(value)) {
    throw fillError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "value" argument must be one of type number or string or an instance of Buffer or Uint8Array. Received ' + describeReceived(value));
  }
  const name = normEncoding(encoding);
  if (stringNeedle) value = bytesFromString(value, encoding, name);
  return __node.bufferSearch(buf, value, offset, reverse, name === "utf16le", stringNeedle);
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
const typedArrayLength = Object.getOwnPropertyDescriptor(typedArrayPrototype, "length").get;
// Unlike instanceof, this does not depend on the prototype, which can be replaced.
const isUint8Array = (value) => typedArrayTag.call(value) === "Uint8Array";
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
      throw unknownEncoding(encoding);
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

function instanceTypeError(value, name, expected = "Buffer or Uint8Array") {
  return fillError(TypeError, "ERR_INVALID_ARG_TYPE", `The "${name}" argument must be an instance of ${expected}. Received ${describeReceived(value)}`);
}

// Reject an index or a count that is not an integer from 0 to `max`.
function checkIndex(value, name, max = kMaxLength) {
  if (typeof value !== "number") throw numberTypeError(value, name);
  if (!Number.isInteger(value)) throw rangeError(name, "an integer", value);
  if (value < 0 || value > max) throw rangeError(name, `>= 0 && <= ${max}`, value);
  return value;
}

// Unlike an index, a size may have a fraction, which is dropped.
function allocate(size) {
  if (typeof size !== "number") throw numberTypeError(size, "size");
  if (!(size >= 0 && size <= kMaxLength)) throw rangeError("size", `>= 0 && <= ${kMaxLength}`, size);
  return new Buffer(size);
}

// The native comparison uses actual view bounds even if length or subarray is shadowed.
function compareBytes(a, b, aStart = 0, aEnd = Infinity, bStart = 0, bEnd = Infinity) {
  return __node.bufferCompare(a, b, aStart, aEnd, bStart, bEnd);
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
    throw instanceTypeError(value, name);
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
const sharedByteLength = Object.getOwnPropertyDescriptor(SharedArrayBuffer.prototype, "byteLength").get;
function arrayBufferLength(value) {
  if (typeof value !== "object" || value === null || !arrayBufferByteLength) return -1;
  try {
    if (value instanceof SharedArrayBuffer) return sharedByteLength.call(value);
    return arrayBufferByteLength.call(value);
  } catch {
    return -1;
  }
}

class Buffer extends Uint8Array {
  static from(value, encOrOffset, length) {
    if (typeof value === "string") {
      // Anything but a string counts as no encoding, so list.map(Buffer.from) works.
      // The native decoder returns a fresh, exact-sized backing store.
      return new Buffer(bytesFromString(value, typeof encOrOffset === "string" ? encOrOffset : "utf8").buffer);
    }
    // Offset coercion can resize the backing store after the brand check.
    if (arrayBufferLength(value) >= 0) {
      let offset = encOrOffset === undefined ? 0 : +encOrOffset;
      if (Number.isNaN(offset)) offset = 0;
      const available = arrayBufferLength(value) - offset;
      if (available < 0) {
        throw fillError(RangeError, "ERR_BUFFER_OUT_OF_BOUNDS", '"offset" is outside of buffer bounds');
      }
      if (length !== undefined) {
        length = +length;
        if (!(length > 0)) length = 0;
        else if (length > available) {
          throw fillError(RangeError, "ERR_BUFFER_OUT_OF_BOUNDS", '"length" is outside of buffer bounds');
        }
      }
      return new Buffer(value, offset, length);
    }
    if (ArrayBuffer.isView(value)) return new Buffer(new Uint8Array(value));
    if (typeof value === "object" && value !== null) {
      const inner = typeof value.valueOf === "function" ? value.valueOf() : undefined;
      if (inner != null && inner !== value && (typeof inner === "string" || typeof inner === "object")) {
        return Buffer.from(inner, encOrOffset, length);
      }
      // The second form is what toJSON() returns.
      const list = value.length === undefined && value.type === "Buffer" && Array.isArray(value.data) ? value.data : value;
      if (list.length !== undefined) {
        const b = new Buffer(typeof list.length === "number" ? Math.max(list.length, 0) : 0);
        for (let i = 0; i < b.length; i++) b[i] = list[i] & 0xff;
        return b;
      }
      if (typeof value[Symbol.toPrimitive] === "function") {
        const text = value[Symbol.toPrimitive]("string");
        if (typeof text === "string") return Buffer.from(text, encOrOffset);
      }
    }
    throw fillError(TypeError, "ERR_INVALID_ARG_TYPE", `The first argument must be of type string or an instance of Buffer, ArrayBuffer, or Array or an Array-like Object. Received ${describeReceived(value)}`);
  }
  // copyBytesFrom(view[, offset[, length]]): offset and length count elements, not bytes.
  static copyBytesFrom(view, offset, length) {
    if (typedArrayTag.call(view) === undefined) throw instanceTypeError(view, "view", "TypedArray");
    const bytes = bytesOfView(view);
    if (bytes.length === 0) return new Buffer(0);
    offset = offset === undefined ? 0 : checkIndex(offset, "offset");
    const size = bytes.length / typedArrayLength.call(view);
    const end = length === undefined ? undefined : (offset + checkIndex(length, "length")) * size;
    return new Buffer(bytes.subarray(offset * size, end));
  }
  static alloc(size, fill, enc) {
    const b = allocate(size);
    return fill === undefined || fill === 0 || b.length === 0 ? b : fillBytes(b, fill, 0, b.length, enc);
  }
  static allocUnsafe(size) {
    return allocate(size);
  }
  // Node distinguishes allocUnsafeSlow (un-pooled) from allocUnsafe; we don't pool, so they are
  // the same. Its presence also matters for feature-detection: safe-buffer only passes the real
  // Buffer through when all four of from/alloc/allocUnsafe/allocUnsafeSlow exist.
  static allocUnsafeSlow(size) {
    return allocate(size);
  }
  static isBuffer(x) {
    return x instanceof Buffer;
  }
  static isEncoding(enc) {
    return typeof enc === "string" && ["utf8", "utf-8", "hex", "base64", "base64url", "latin1", "binary", "ascii", "ucs2", "ucs-2", "utf16le", "utf-16le"].includes(enc.toLowerCase());
  }
  static compare(a, b) {
    if (!isUint8Array(a)) throw instanceTypeError(a, "buf1");
    if (!isUint8Array(b)) throw instanceTypeError(b, "buf2");
    return compareBytes(a, b);
  }
  static byteLength(str, enc) {
    if (typeof str === "string") return __node.bufferByteLength(str, normEncoding(enc));
    if (ArrayBuffer.isView(str) || str instanceof ArrayBuffer || str instanceof SharedArrayBuffer) {
      return str.byteLength;
    }
    throw fillError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "string" argument must be of type string or an instance of Buffer or ArrayBuffer. Received ' + describeReceived(str));
  }
  static concat(list, length) {
    if (!Array.isArray(list)) throw instanceTypeError(list, "list", "Array");
    // Node doesn't look at the length of an empty list.
    if (list.length === 0) return new Buffer(0);
    if (length !== undefined) checkIndex(length, "length", Number.MAX_SAFE_INTEGER);
    // Check every item, including those that a short length leaves out.
    let total = 0;
    const read = (i) => {
      const item = list[i];
      if (!isUint8Array(item)) throw instanceTypeError(item, `list[${i}]`);
      return item;
    };
    for (let i = 0; i < list.length; i++) total += read(i).length;
    if (length === undefined) length = total;
    const out = new Buffer(length);
    let offset = 0;
    // A getter can return another value now, so check what is copied too.
    for (let i = 0; i < list.length; i++) {
      const item = read(i);
      if (offset + item.length > length) {
        out.set(item.subarray(0, length - offset), offset);
        break;
      }
      out.set(item, offset);
      offset += item.length;
    }
    return out;
  }
  // Bounds are truncated and clamped. A negative one counts as 0, not from the end as in slice().
  toString(enc, start, end) {
    start = Math.max(Math.trunc(start) || 0, 0);
    end = end === undefined ? this.length : Math.min(Math.trunc(end) || 0, typedArrayLength.call(this));
    // Node looks at the encoding only when there is something to decode.
    if (start >= end) return "";
    if (!enc && enc !== undefined) throw unknownEncoding(enc);
    return stringFromBytes(this, enc, start, end);
  }
  // Writes whole characters only, so the count can be lower than the space available.
  write(string, offset, length, enc) {
    const size = typedArrayLength.call(this);
    if (offset === undefined) {
      // Node ignores the other arguments here.
      length = enc = undefined;
    } else if (length === undefined && typeof offset === "string") {
      enc = offset;
      offset = undefined;
    }
    offset = offset === undefined ? 0 : checkIndex(offset, "offset", size);
    if (typeof length === "string") {
      enc = length;
      length = undefined;
    }
    let n = size - offset;
    if (length !== undefined) n = Math.min(checkIndex(length, "length", size), n);
    if (typeof string !== "string") throw fillError(TypeError, "ERR_INVALID_ARG_TYPE", "argument must be a string");
    const src = bytesFromString(string, enc);
    if (src.length <= n) n = src.length;
    else if (normEncoding(enc) === "utf8") while (n > 0 && (src[n] & 0xc0) === 0x80) n--;
    else if (normEncoding(enc) === "utf16le") n -= n % 2;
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
    if (!isUint8Array(other)) throw instanceTypeError(other, "otherBuffer");
    return typedArrayLength.call(other) === typedArrayLength.call(this) && compareBytes(this, other) === 0;
  }
  compare(target, targetStart, targetEnd, sourceStart, sourceEnd) {
    if (!isUint8Array(target)) throw instanceTypeError(target, "target");
    if (arguments.length === 1) return compareBytes(this, target);
    targetStart = targetStart === undefined ? 0 : checkIndex(targetStart, "targetStart");
    targetEnd = targetEnd === undefined ? target.length : checkIndex(targetEnd, "targetEnd", target.length);
    sourceStart = sourceStart === undefined ? 0 : checkIndex(sourceStart, "sourceStart");
    sourceEnd = sourceEnd === undefined ? this.length : checkIndex(sourceEnd, "sourceEnd", this.length);
    return compareBytes(this, target, sourceStart, sourceEnd, targetStart, targetEnd);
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

// Coerce the ArrayBuffer and TypedArray inputs that isAscii/isUtf8 accept into a byte view,
// throwing Node's ERR_INVALID_ARG_TYPE for anything else (notably strings, which Node rejects).
function bytesOf(input, name) {
  if (input instanceof ArrayBuffer || input instanceof SharedArrayBuffer) return new Uint8Array(input);
  if (isUint8Array(input)) return input;
  if (typedArrayTag.call(input) !== undefined) return bytesOfView(input);
  throw instanceTypeError(input, name, "ArrayBuffer, Buffer, or TypedArray");
}

function isAscii(input) {
  return __node.bufferValidate(bytesOf(input, "input"), true);
}

function isUtf8(input) {
  return __node.bufferValidate(bytesOf(input, "input"), false);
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
  let text = stringFromBytes(bytes, fromEnc);
  // A character the target cannot hold becomes one question mark, or nothing if it is invisible, like a BOM.
  const substitute = (char) => (/\p{Default_Ignorable_Code_Point}/u.test(char) ? "" : "?");
  const target = normEncoding(toEnc);
  if (target === "latin1") text = text.replace(/[^\x00-\xff]/gu, substitute);
  else if (target === "ascii") text = text.replace(/[^\x00-\x7f]/gu, substitute);
  return new Buffer(bytesFromString(text, toEnc));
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
