// Node's advanced child channel uses V8 ValueSerializer, distinct from Lumen's
// private structured-clone format. Each payload has its own reference table.
const ipcLimit = 64 * 1024 * 1024;
const ipcViews = [Int8Array, Uint8Array, Uint8ClampedArray, Int16Array, Uint16Array,
  Int32Array, Uint32Array, Float32Array, Float64Array, DataView, Buffer, BigInt64Array, BigUint64Array];

function encodeAdvanced(message) {
  const out = [0, 0, 0, 0, 255, 15];
  const refs = new Map();
  function uint(n) {
    while (n >= 128) { out.push(128 | (n & 127)); n >>>= 7; }
    out.push(n);
  }
  function bytes(data) {
    if (out.length + data.length > ipcLimit + 4) throw new RangeError("IPC message too large");
    for (let i = 0; i < data.length; i++) out.push(data[i]);
  }
  function double(n) {
    const view = new DataView(new ArrayBuffer(8));
    view.setFloat64(0, n, true);
    bytes(new Uint8Array(view.buffer));
  }
  function write(v, depth) {
    if (depth > 256) throw new RangeError("IPC message too deep");
    if (v === null) return out.push(48);
    if (v === undefined) return out.push(95);
    if (typeof v === "boolean") return out.push(v ? 84 : 70);
    if (typeof v === "number") { out.push(78); return double(v); }
    if (typeof v === "string") {
      const data = Buffer.from(v);
      out.push(83); uint(data.length); return bytes(data);
    }
    if (typeof v === "bigint") {
      let n = v < 0n ? -v : v;
      const data = [];
      while (n) { data.push(Number(n & 255n)); n >>= 8n; }
      while (data.length % 8) data.push(0);
      out.push(90); uint(data.length * 2 + Number(v < 0n)); return bytes(data);
    }
    if (typeof v !== "object") throw new TypeError("Value cannot be cloned");
    if (refs.has(v)) { out.push(94); return uint(refs.get(v)); }
    refs.set(v, refs.size);
    if (v instanceof Date) { out.push(68); return double(v.getTime()); }
    if (v instanceof ArrayBuffer) { out.push(66); uint(v.byteLength); return bytes(new Uint8Array(v)); }
    if (ArrayBuffer.isView(v)) {
      const id = Buffer.isBuffer(v) ? 10 : ipcViews.indexOf(v.constructor);
      if (id < 0) throw new TypeError("Unsupported IPC view");
      out.push(92); uint(id); uint(v.byteLength);
      return bytes(new Uint8Array(v.buffer, v.byteOffset, v.byteLength));
    }
    if (v instanceof Map || v instanceof Set) {
      const map = v instanceof Map;
      out.push(map ? 59 : 39);
      v.forEach((value, key) => {
        if (map) write(key, depth + 1);
        write(value, depth + 1);
      });
      out.push(map ? 58 : 44); return uint(v.size * (map ? 2 : 1));
    }
    const array = Array.isArray(v);
    if (!array && Object.getPrototypeOf(v) !== Object.prototype && Object.getPrototypeOf(v) !== null)
      throw new TypeError("Unsupported IPC object");
    out.push(array ? 97 : 111);
    if (array) uint(v.length);
    const keys = Object.keys(v);
    for (const key of keys) { write(key, depth + 1); write(v[key], depth + 1); }
    out.push(array ? 64 : 123); uint(keys.length);
    if (array) uint(v.length);
  }
  write(message, 0);
  const frame = Buffer.from(out);
  const length = frame.length - 4;
  for (let i = 0; i < 4; i++) frame[i] = length >>> (24 - i * 8);
  return frame;
}

function decodeAdvanced(data) {
  let pos = 0;
  const refs = [];
  function check(ok) { if (!ok) throw new Error("Invalid advanced IPC message"); }
  function byte() { check(pos < data.length); return data[pos++]; }
  function uint() {
    let n = 0;
    for (let shift = 0; shift <= 28; shift += 7) {
      const b = byte();
      check(shift < 28 || b < 16);
      n |= (b & 127) << shift;
      if (b < 128) return n >>> 0;
    }
  }
  function take(n) {
    check(n <= data.length - pos);
    pos += n;
    return data.subarray(pos - n, pos);
  }
  function double() {
    const b = take(8);
    return new DataView(b.buffer, b.byteOffset, 8).getFloat64(0, true);
  }
  function remember(v) { refs.push(v); return v; }
  function read(depth) {
    check(depth <= 256);
    while (data[pos] === 0) pos++; // padding before UTF-16 strings
    const tag = String.fromCharCode(byte());
    switch (tag) {
      case "_": return undefined;
      case "0": return null;
      case "T": return true;
      case "F": return false;
      case "I": { const n = uint(); return (n >>> 1) ^ -(n & 1); }
      case "U": return uint();
      case "N": return double();
      case "Z": {
        const bits = uint();
        const bytes = take(bits >>> 1);
        let n = 0n;
        for (let i = bytes.length - 1; i >= 0; i--) n = (n << 8n) | BigInt(bytes[i]);
        return bits & 1 ? -n : n;
      }
      case '"': return take(uint()).toString("latin1");
      case "S": return take(uint()).toString();
      case "c": { const n = uint(); check(n % 2 === 0); return take(n).toString("utf16le"); }
      case "^": { const id = uint(); check(id < refs.length); return refs[id]; }
      case "D": return remember(new Date(double()));
      case "B": return remember(new Uint8Array(take(uint())).buffer);
      case "\\": {
        const id = uint();
        check(id < ipcViews.length);
        const bytes = take(uint());
        return remember(id === 10 ? Buffer.from(bytes) : new ipcViews[id](new Uint8Array(bytes).buffer));
      }
      case ";": case "'": {
        const map = tag === ";";
        const result = remember(map ? new Map() : new Set());
        let count = 0;
        while (data[pos] !== (map ? 58 : 44)) {
          const key = read(depth + 1);
          if (map) result.set(key, read(depth + 1));
          else result.add(key);
          count += map ? 2 : 1;
        }
        pos++; check(uint() === count); return result;
      }
      case "o": case "A": case "a": {
        const array = tag !== "o";
        const length = array ? uint() : 0;
        check(length <= ipcLimit);
        const result = remember(array ? [] : {});
        if (tag === "A") {
          check(length <= data.length - pos);
          for (let i = 0; i < length; i++) {
            if (data[pos] === 45) pos++;
            else result[i] = read(depth + 1);
          }
        }
        const end = tag === "A" ? 36 : array ? 64 : 123;
        let count = 0;
        while (data[pos] !== end) {
          const key = read(depth + 1);
          check(typeof key === "string" || typeof key === "number");
          Object.defineProperty(result, key, {value:read(depth + 1), enumerable:true, writable:true, configurable:true});
          count++;
        }
        pos++; check(uint() === count);
        if (array) { check(uint() === length && result.length <= length); result.length = length; }
        return result;
      }
      default: throw new Error("Unsupported advanced IPC tag");
    }
  }
  check(byte() === 255 && uint() === 15);
  const value = read(0);
  check(pos === data.length);
  return value;
}
