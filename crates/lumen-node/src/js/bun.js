// The `bun` module and the `Bun` global (same object identity: require("bun") === globalThis.Bun).
// Parity target is Bun v1.2.21's require("bun") surface. Everything backable by lumen's existing
// node: glue (zlib/crypto/child_process/fs/url/util/dns) or the WHATWG globals is implemented for
// real; anything that still needs a native client lumen doesn't have (postgres) is an honest
// throwing stub rather than a wrong answer.
//
// This block is wrapped (build.rs wrap:true) so its top-level names stay private. It loads right
// before module.js so require("bun") resolves through CORE, and can reach the sibling builtins via
// __builtins.get(...) lazily (module.js's Module is only registered after this file runs).

const proc = globalThis.process;
const nodeZlib = __builtins.get("zlib");
const nodeCrypto = __builtins.get("crypto");
const nodeChild = __builtins.get("child_process");
const nodeFs = __builtins.get("fs");
const nodeUrl = __builtins.get("url");
const nodeUtil = __builtins.get("util");
const nodePath = __builtins.get("path");
const nodeDns = __builtins.get("dns");
const nodeNet = __builtins.get("net");
const nodeDgram = __builtins.get("dgram");

// ---- byte helpers -----------------------------------------------------------------------------
function toU8(x) {
  if (x == null) return new Uint8Array(0);
  if (typeof x === "string") return Buffer.from(x, "utf8");
  if (x instanceof ArrayBuffer) return new Uint8Array(x);
  if (ArrayBuffer.isView(x)) return new Uint8Array(x.buffer, x.byteOffset, x.byteLength);
  return Buffer.from(String(x), "utf8");
}
// ---- identity / environment -------------------------------------------------------------------
const version = "1.2.21";
// The upstream git revision of the Bun we emulate. Fixed string (lumen is not built from Bun).
const revision = "7c45ed97def1264717a1b55ab0f789f2ea58f986";

// ---- timing -----------------------------------------------------------------------------------
const START_NS = proc.hrtime.bigint();
function nanoseconds() {
  return Number(proc.hrtime.bigint() - START_NS);
}
function sleep(ms) {
  if (typeof ms === "object" && ms instanceof Date) ms = ms.getTime() - Date.now();
  return new Promise((r) => setTimeout(r, Math.max(0, Number(ms) || 0)));
}
function sleepSync(ms) {
  const end = Date.now() + Math.max(0, Number(ms) || 0);
  while (Date.now() < end) { /* busy-wait: Bun.sleepSync blocks the thread by contract */ }
}

// ---- escapeHTML / stripANSI / stringWidth -----------------------------------------------------
function escapeHTML(input) {
  const s = typeof input === "string" ? input : String(input);
  let out = "";
  for (let i = 0; i < s.length; i++) {
    const c = s[i];
    out += c === "&" ? "&amp;"
      : c === "<" ? "&lt;"
      : c === ">" ? "&gt;"
      : c === '"' ? "&quot;"
      : c === "'" ? "&#x27;"
      : c;
  }
  return out;
}

// The canonical ansi-regex (matches CSI/OSC control sequences).
const ANSI_RE = /[\u001B\u009B][[\]()#;?]*(?:(?:(?:[a-zA-Z\d]*(?:;[-a-zA-Z\d\/#&.:=?%@~_]*)*)?\u0007)|(?:(?:\d{1,4}(?:;\d{0,4})*)?[\dA-PR-TZcf-ntqry=><~]))/g;
function stripANSI(s) {
  return String(s).replace(ANSI_RE, "");
}

const WIDE_RANGES = [
  [0x1100, 0x115f], [0x2329, 0x232a], [0x2e80, 0x303e], [0x3041, 0x33ff], [0x3400, 0x4dbf],
  [0x4e00, 0x9fff], [0xa000, 0xa4cf], [0xac00, 0xd7a3], [0xf900, 0xfaff], [0xfe10, 0xfe19],
  [0xfe30, 0xfe6f], [0xff00, 0xff60], [0xffe0, 0xffe6], [0x1f300, 0x1faff], [0x20000, 0x3fffd],
];
function isWide(cp) {
  for (const [a, b] of WIDE_RANGES) if (cp >= a && cp <= b) return true;
  return false;
}
function stringWidth(str, _opts) {
  const s = stripANSI(typeof str === "string" ? str : String(str));
  let w = 0;
  for (const ch of s) {
    const cp = ch.codePointAt(0);
    // Nonprinting C0 and C1 controls (including DEL) occupy no terminal columns.
    if (cp < 0x20 || (cp >= 0x7f && cp <= 0x9f)) continue;
    if ((cp >= 0x200b && cp <= 0x200f) || (cp >= 0x0300 && cp <= 0x036f)) continue;
    w += isWide(cp) ? 2 : 1;
  }
  return w;
}

// ---- deepEquals / deepMatch -------------------------------------------------------------------
const arrayBufferByteLength = Object.getOwnPropertyDescriptor(ArrayBuffer.prototype, "byteLength").get;
const isArrayBuffer = __node.isArrayBuffer;

function arrayBufferLength(value) {
  // Check the receiver without throwing for ordinary objects or depending on its prototype.
  if (!isArrayBuffer(value)) return null;
  try {
    return arrayBufferByteLength.call(value);
  } catch {
    return null;
  }
}

function equalBytes(a, b) {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return false;
  return true;
}

function deepEquals(a, b, strict) {
  return eq(a, b, !!strict, new Set());
}
function eq(a, b, strict, seen) {
  if (Object.is(a, b)) return true;
  if (typeof a !== "object" || typeof b !== "object" || a === null || b === null) {
    return !strict && a == b && typeof a === typeof b ? a === b : a === b;
  }
  const aBufferLength = arrayBufferLength(a), bBufferLength = arrayBufferLength(b);
  if (aBufferLength !== null || bBufferLength !== null) {
    if (aBufferLength !== bBufferLength) return false;
    // A detached buffer has zero bytes, and constructing a view of it throws.
    return aBufferLength === 0 || equalBytes(new Uint8Array(a), new Uint8Array(b));
  }
  if (seen.has(a)) return true;
  seen.add(a);
  if (a instanceof Date || b instanceof Date) return a instanceof Date && b instanceof Date && a.getTime() === b.getTime();
  if (a instanceof RegExp || b instanceof RegExp) return String(a) === String(b);
  const aArr = Array.isArray(a), bArr = Array.isArray(b);
  if (aArr !== bArr) return false;
  if (aArr) {
    if (a.length !== b.length) return false;
    for (let i = 0; i < a.length; i++) if (!eq(a[i], b[i], strict, seen)) return false;
    return true;
  }
  if (ArrayBuffer.isView(a) || ArrayBuffer.isView(b)) {
    return equalBytes(toU8(a), toU8(b));
  }
  if (a instanceof Map || b instanceof Map) {
    if (!(a instanceof Map && b instanceof Map) || a.size !== b.size) return false;
    for (const [k, v] of a) { if (!b.has(k) || !eq(v, b.get(k), strict, seen)) return false; }
    return true;
  }
  if (a instanceof Set || b instanceof Set) {
    if (!(a instanceof Set && b instanceof Set) || a.size !== b.size) return false;
    for (const v of a) if (!b.has(v)) return false;
    return true;
  }
  if (strict && Object.getPrototypeOf(a) !== Object.getPrototypeOf(b)) return false;
  const ka = Object.keys(a), kb = Object.keys(b);
  if (ka.length !== kb.length) return false;
  for (const k of ka) {
    if (!Object.prototype.hasOwnProperty.call(b, k)) return false;
    if (!eq(a[k], b[k], strict, seen)) return false;
  }
  return true;
}
function deepMatch(subset, obj) {
  if (subset === obj) return true;
  if (typeof subset !== "object" || subset === null) return Object.is(subset, obj);
  if (typeof obj !== "object" || obj === null) return false;
  if (Array.isArray(subset)) {
    if (!Array.isArray(obj) || obj.length !== subset.length) return false;
    return subset.every((v, i) => deepMatch(v, obj[i]));
  }
  for (const k of Object.keys(subset)) {
    if (!Object.prototype.hasOwnProperty.call(obj, k)) return false;
    if (!deepMatch(subset[k], obj[k])) return false;
  }
  return true;
}

// ---- hashing ----------------------------------------------------------------------------------
// All of Bun.hash is real and verified bit-for-bit against Bun 1.2.21 (oracle fixture:
// crates/lumen-node/tests/fixtures/bun_hash_oracle.txt). crc32/adler32 stay in JS (cheap);
// wyhash/cityHash/xxHash/murmur/rapidhash are native ops (__bunhash, crates/lumen-node/src/
// bunhash.rs) ported from the exact Zig stdlib sources Bun compiles in.
//
// Input coercion mirrors Bun's hashWrap: no argument → ""; ArrayBuffer/TypedArray/DataView →
// their bytes; anything else (including explicit undefined/null) → String(x) as UTF-8. The seed
// mirrors JSC toUInt64NoTruncate: bigint → mod 2^64; int32 numbers sign-extend (so -1 →
// 2^64-1); other integer doubles are used only when 0 <= d < 2^51 (JSC int52 — negative doubles
// clamp to 0); everything else (non-integer, NaN, ±Inf, non-number) → 0.
const HASH_EMPTY = new Uint8Array(0);
function hashBytes(args) {
  if (args.length === 0) return HASH_EMPTY;
  const x = args[0];
  if (typeof x === "string") return Buffer.from(x, "utf8");
  if (x instanceof ArrayBuffer) return new Uint8Array(x);
  if (ArrayBuffer.isView(x)) return new Uint8Array(x.buffer, x.byteOffset, x.byteLength);
  return Buffer.from(String(x), "utf8");
}
function hashSeed(args) {
  const s = args[1];
  if (typeof s === "bigint") return BigInt.asUintN(64, s);
  if (typeof s === "number") {
    if ((s | 0) === s) return BigInt.asUintN(64, BigInt(s | 0));
    if (Number.isInteger(s) && s > 0 && s < 2 ** 51) return BigInt(s);
  }
  return 0n;
}
const hashU64 = (v) => BigInt.asUintN(64, v);
function adler32Core(b) {
  let a = 1, s = 0;
  for (let i = 0; i < b.length; i++) { a = (a + b[i]) % 65521; s = (s + a) % 65521; }
  return ((s << 16) | a) >>> 0;
}
// Bun.hash(input, seed) IS wyhash (the same callback object in Bun).
const hash = function hash(...args) {
  return hashU64(__bunhash.wyhash(hashBytes(args), hashSeed(args)));
};
hash.wyhash = function wyhash(...args) { return hashU64(__bunhash.wyhash(hashBytes(args), hashSeed(args))); };
hash.cityHash64 = function cityHash64(...args) { return hashU64(__bunhash.cityHash64(hashBytes(args), hashSeed(args))); };
hash.xxHash64 = function xxHash64(...args) { return hashU64(__bunhash.xxHash64(hashBytes(args), hashSeed(args))); };
hash.xxHash3 = function xxHash3(...args) { return hashU64(__bunhash.xxHash3(hashBytes(args), hashSeed(args))); };
hash.murmur64v2 = function murmur64v2(...args) { return hashU64(__bunhash.murmur64v2(hashBytes(args), hashSeed(args))); };
hash.rapidhash = function rapidhash(...args) { return hashU64(__bunhash.rapidhash(hashBytes(args), hashSeed(args))); };
hash.cityHash32 = function cityHash32(...args) { return __bunhash.cityHash32(hashBytes(args)); }; // seed ignored, like Bun
hash.xxHash32 = function xxHash32(...args) { return __bunhash.xxHash32(hashBytes(args), hashSeed(args)); };
hash.murmur32v3 = function murmur32v3(...args) { return __bunhash.murmur32v3(hashBytes(args), hashSeed(args)); };
hash.murmur32v2 = function murmur32v2(...args) { return __bunhash.murmur32v2(hashBytes(args), hashSeed(args)); };
hash.crc32 = function crc32(...args) { return __zlib.crc32(hashBytes(args), 0); }; // seed ignored, like Bun
hash.adler32 = function adler32(...args) { return adler32Core(hashBytes(args)); };

// ---- CryptoHasher / MD5 / SHA* ----------------------------------------------------------------
// Backed by node crypto (md5/sha1/sha256/sha384/sha512/sha512-224/sha512-256 are real; every other
// algorithm throws at the crypto layer, which is the honest outcome — lumen has no impl for them).
class CryptoHasher {
  constructor(algorithm, hmacKey) {
    this.algorithm = algorithm;
    this._inner = hmacKey !== undefined
      ? nodeCrypto.createHmac(algorithm, hmacKey)
      : nodeCrypto.createHash(algorithm);
  }
  update(data, encoding) {
    this._inner.update(ArrayBuffer.isView(data) || data instanceof ArrayBuffer ? Buffer.from(toU8(data)) : data, encoding);
    return this;
  }
  digest(encoding) {
    const out = this._inner.digest();
    return encoding ? out.toString(encoding) : new Uint8Array(out);
  }
  static hash(algorithm, input, encoding) {
    const h = nodeCrypto.createHash(algorithm);
    h.update(Buffer.from(toU8(input)));
    const out = h.digest();
    return encoding ? out.toString(encoding) : new Uint8Array(out);
  }
}
CryptoHasher.algorithms = ["md5", "sha1", "sha256", "sha384", "sha512", "sha512-224", "sha512-256"];

function makeHashClass(algo) {
  const C = class {
    constructor() { this._h = nodeCrypto.createHash(algo); }
    update(data, enc) { this._h.update(Buffer.from(toU8(data)), enc); return this; }
    digest(enc) { const o = this._h.digest(); return enc ? o.toString(enc) : new Uint8Array(o); }
    static hash(data, enc) {
      const h = nodeCrypto.createHash(algo);
      h.update(Buffer.from(toU8(data)));
      const o = h.digest();
      return enc ? o.toString(enc) : new Uint8Array(o);
    }
  };
  return C;
}
// md5/sha1/sha256/sha384/sha512/sha512-256 are real; md4/sha224 throw at construct/hash time.
const MD5 = makeHashClass("md5");
const MD4 = makeHashClass("md4");
const SHA1 = makeHashClass("sha1");
const SHA224 = makeHashClass("sha224");
const SHA256 = makeHashClass("sha256");
const SHA384 = makeHashClass("sha384");
const SHA512 = makeHashClass("sha512");
const SHA512_256 = makeHashClass("sha512-256");

// Bun.sha is the SHA-512/256 one-shot (real: native SHA-512 core in lumen-node/src/crypto.rs).
function sha(input, encoding) {
  return SHA512_256.hash(input, encoding);
}

// ---- UUID v5 / v7 -----------------------------------------------------------------------------
const UUID_NS = {
  dns: "6ba7b810-9dad-11d1-80b4-00c04fd430c8",
  url: "6ba7b811-9dad-11d1-80b4-00c04fd430c8",
  oid: "6ba7b812-9dad-11d1-80b4-00c04fd430c8",
  x500: "6ba7b814-9dad-11d1-80b4-00c04fd430c8",
};
function uuidBytesToStr(b) {
  const h = [];
  for (let i = 0; i < 16; i++) h.push(b[i].toString(16).padStart(2, "0"));
  return `${h.slice(0, 4).join("")}-${h.slice(4, 6).join("")}-${h.slice(6, 8).join("")}-${h.slice(8, 10).join("")}-${h.slice(10, 16).join("")}`;
}
function uuidStrToBytes(s) {
  const hex = s.replace(/-/g, "");
  const out = new Uint8Array(16);
  for (let i = 0; i < 16; i++) out[i] = parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  return out;
}
function randomUUIDv5(name, namespace, encoding) {
  const nsStr = UUID_NS[namespace] || namespace;
  if (typeof nsStr !== "string" || !/^[0-9a-f-]{36}$/i.test(nsStr)) throw new TypeError("Invalid namespace");
  const nsBytes = uuidStrToBytes(nsStr);
  const nameBytes = toU8(name);
  const buf = new Uint8Array(nsBytes.length + nameBytes.length);
  buf.set(nsBytes, 0);
  buf.set(nameBytes, nsBytes.length);
  const digest = new Uint8Array(nodeCrypto.createHash("sha1").update(Buffer.from(buf)).digest());
  const out = digest.slice(0, 16);
  out[6] = (out[6] & 0x0f) | 0x50; // version 5
  out[8] = (out[8] & 0x3f) | 0x80; // RFC 4122 variant
  if (encoding === "buffer") return Buffer.from(out);
  return uuidBytesToStr(out);
}
function randomUUIDv7(encoding, timestamp) {
  const ts = timestamp === undefined ? Date.now() : (timestamp instanceof Date ? timestamp.getTime() : Number(timestamp));
  const out = new Uint8Array(16);
  const rnd = new Uint8Array(16);
  globalThis.crypto.getRandomValues(rnd);
  let t = BigInt(ts);
  for (let i = 5; i >= 0; i--) { out[i] = Number(t & 0xffn); t >>= 8n; }
  out.set(rnd.subarray(6, 16), 6);
  out[6] = (out[6] & 0x0f) | 0x70; // version 7
  out[8] = (out[8] & 0x3f) | 0x80; // variant
  if (encoding === "buffer") return Buffer.from(out);
  return uuidBytesToStr(out);
}

// ---- peek -------------------------------------------------------------------------------------
// lumen exposes no synchronous promise-state introspection, so peek is best-effort per Bun's
// contract: a non-thenable resolves to itself; a pending/unknown promise returns the promise.
function isThenable(x) {
  return x != null && (typeof x === "object" || typeof x === "function") && typeof x.then === "function";
}
function peek(value) {
  return isThenable(value) ? value : value;
}
peek.status = (value) => (isThenable(value) ? "pending" : "fulfilled");

// ---- which ------------------------------------------------------------------------------------
function which(cmd, options) {
  cmd = String(cmd);
  const opts = options || {};
  if (cmd.includes("/")) {
    try { const st = nodeFs.statSync(cmd); if (st.isFile()) return nodePath.resolve(cmd); } catch { /* fall through */ }
    return null;
  }
  const pathVar = opts.PATH !== undefined ? opts.PATH : (proc.env.PATH || "");
  const cwd = opts.cwd || proc.cwd();
  for (const dir of pathVar.split(":")) {
    if (!dir) continue;
    const base = nodePath.isAbsolute(dir) ? dir : nodePath.resolve(cwd, dir);
    const full = nodePath.join(base, cmd);
    try {
      const st = nodeFs.statSync(full);
      if (st.isFile()) return full;
    } catch { /* not here */ }
  }
  return null;
}

function openInEditor(path, options = {}) {
  path = String(path);
  if (path.startsWith("file:")) path = nodeUrl.fileURLToPath(path);
  path = nodePath.resolve(path);
  const configured = options.editor || proc.env.VISUAL || proc.env.EDITOR;
  if (!configured) throw new Error("Bun.openInEditor could not detect an editor from VISUAL or EDITOR");
  const parts = String(configured).trim().split(/\s+/), command = parts.shift();
  const line = options.line === undefined ? undefined : Math.max(1, Number(options.line) || 1);
  const column = options.column === undefined ? undefined : Math.max(1, Number(options.column) || 1);
  const name = nodePath.basename(command).toLowerCase();
  if (["code", "code-insiders", "codium", "cursor", "vscode"].includes(name)) {
    parts.push("--goto", `${path}${line ? `:${line}${column ? `:${column}` : ""}` : ""}`);
  } else if (["subl", "sublime", "sublime_text"].includes(name)) {
    parts.push(`${path}${line ? `:${line}${column ? `:${column}` : ""}` : ""}`);
  } else {
    if (line) parts.push(`+${line}`);
    parts.push(path);
  }
  nodeChild.spawn(command, parts, { stdio: "ignore" }).unref();
}

function plugin(definition) {
  if (!definition || typeof definition !== "object" || typeof definition.setup !== "function") {
    throw new TypeError("Bun.plugin expects an object with a setup function");
  }
  const resolveRules = [], loadRules = [];
  const addRule = (list, options, callback, name) => {
    if (!options || !(options.filter instanceof RegExp)) throw new TypeError(`${name} requires a RegExp filter`);
    if (options.namespace && options.namespace !== "file") throw new Error(`${name} namespaces require Bun.build and are not supported by the runtime loader`);
    if (typeof callback !== "function") throw new TypeError(`${name} callback must be a function`);
    list.push({ filter: options.filter, callback });
  };
  const builder = {
    onResolve: (options, callback) => addRule(resolveRules, options, callback, "onResolve"),
    onLoad: (options, callback) => addRule(loadRules, options, callback, "onLoad"),
    config: { target: "bun" },
  };
  const register = () => {
    const module = __builtins.get("module");
    return module.registerHooks({
      resolve(specifier, context, nextResolve) {
        for (const rule of resolveRules) {
          rule.filter.lastIndex = 0;
          if (!rule.filter.test(specifier)) continue;
          const importer = context.parentURL && context.parentURL.startsWith("file:") ? nodeUrl.fileURLToPath(context.parentURL) : "";
          const result = rule.callback({ path: specifier, importer, namespace: "file", resolveDir: importer ? nodePath.dirname(importer) : proc.cwd(), kind: "require-call" });
          if (isThenable(result)) throw new Error("Bun.plugin onResolve callbacks must be synchronous in the runtime loader");
          if (result && result.path) {
            const path = nodePath.isAbsolute(result.path) ? result.path : nodePath.resolve(result.resolveDir || proc.cwd(), result.path);
            return { url: nodeUrl.pathToFileURL(path).href, shortCircuit: true };
          }
        }
        return nextResolve(specifier, context);
      },
      load(url, context, nextLoad) {
        const path = url.startsWith("file:") ? nodeUrl.fileURLToPath(url) : url;
        for (const rule of loadRules) {
          rule.filter.lastIndex = 0;
          if (!rule.filter.test(path)) continue;
          const result = rule.callback({ path, namespace: "file", loader: context.format });
          if (isThenable(result)) throw new Error("Bun.plugin onLoad callbacks must be synchronous in the runtime loader");
          if (result?.loader === "object") {
            if (result.exports === null || typeof result.exports !== "object") {
              throw new TypeError("Bun.plugin object loader requires an exports object");
            }
            return { format: "object", exports: result.exports, shortCircuit: true };
          }
          if (result && result.contents !== undefined) {
            const loader = result.loader || "js";
            if (!["js", "jsx", "json"].includes(loader)) throw new Error(`Bun.plugin loader '${loader}' is not supported by the runtime loader`);
            return { format: loader === "json" ? "json" : "commonjs", source: result.contents, shortCircuit: true };
          }
        }
        return nextLoad(url, context);
      },
    });
  };
  const setup = definition.setup(builder);
  return isThenable(setup) ? setup.then(register) : register();
}

// ---- zlib one-shots (Bun returns Uint8Array) --------------------------------------------------
const gzipSync = (data) => new Uint8Array(nodeZlib.gzipSync(Buffer.from(toU8(data))));
const gunzipSync = (data) => new Uint8Array(nodeZlib.gunzipSync(Buffer.from(toU8(data))));
const deflateSync = (data) => new Uint8Array(nodeZlib.deflateSync(Buffer.from(toU8(data))));
const inflateSync = (data) => new Uint8Array(nodeZlib.inflateSync(Buffer.from(toU8(data))));

// ---- misc buffer utilities --------------------------------------------------------------------
function concatArrayBuffers(buffers, maxLength, asUint8Array) {
  if (typeof maxLength === "boolean") { asUint8Array = maxLength; maxLength = undefined; }
  let total = 0;
  const parts = [];
  for (const b of buffers) { const u = toU8(b); parts.push(u); total += u.length; }
  if (typeof maxLength === "number") total = Math.min(total, maxLength);
  const out = new Uint8Array(total);
  let off = 0;
  for (const p of parts) {
    if (off >= total) break;
    const take = Math.min(p.length, total - off);
    out.set(p.subarray(0, take), off);
    off += take;
  }
  return asUint8Array ? out : out.buffer;
}
function allocUnsafe(size) {
  return Buffer.allocUnsafe(size);
}
function indexOfLine(buffer, offset = 0) {
  const b = toU8(buffer);
  for (let i = offset | 0; i < b.length; i++) if (b[i] === 0x0a) return i;
  return -1;
}

// ---- readableStreamTo* ------------------------------------------------------------------------
async function drainStream(stream) {
  const reader = stream.getReader();
  const chunks = [];
  while (true) {
    const { done, value } = await reader.read();
    if (done) break;
    chunks.push(value);
  }
  return chunks;
}
async function collectStreamBytes(stream) {
  const chunks = await drainStream(stream);
  return Buffer.concat(chunks.map((c) => Buffer.from(toU8(c))));
}
const readableStreamToArray = (s) => drainStream(s);
async function readableStreamToArrayBuffer(s) {
  const b = await collectStreamBytes(s);
  return b.buffer.slice(b.byteOffset, b.byteOffset + b.byteLength);
}
const readableStreamToBytes = async (s) => new Uint8Array(await collectStreamBytes(s));
const readableStreamToBlob = async (s) => new Blob([await collectStreamBytes(s)]);
const readableStreamToText = async (s) => (await collectStreamBytes(s)).toString("utf8");
const readableStreamToJSON = async (s) => JSON.parse(await readableStreamToText(s));
async function readableStreamToFormData(stream, boundary) {
  const bytes = await collectStreamBytes(stream);
  const headers = boundary ? { "content-type": `multipart/form-data; boundary=${boundary}` } : undefined;
  return new Response(bytes, headers ? { headers } : undefined).formData();
}

// ---- ArrayBufferSink --------------------------------------------------------------------------
class ArrayBufferSink {
  constructor() { this._chunks = []; this._stream = false; this._asUint8 = false; }
  start(options) {
    this._chunks = [];
    if (options) { this._stream = !!options.stream; this._asUint8 = !!options.asUint8Array; }
    return this;
  }
  write(chunk) { const u = toU8(chunk); this._chunks.push(u); return u.length; }
  _drain() {
    const b = Buffer.concat(this._chunks.map((c) => Buffer.from(c)));
    this._chunks = [];
    return b;
  }
  flush() {
    if (!this._stream) return 0;
    const b = this._drain();
    const ab = b.buffer.slice(b.byteOffset, b.byteOffset + b.byteLength);
    return this._asUint8 ? new Uint8Array(ab) : ab;
  }
  end() {
    const b = this._drain();
    const ab = b.buffer.slice(b.byteOffset, b.byteOffset + b.byteLength);
    return this._asUint8 ? new Uint8Array(ab) : ab;
  }
}

// ---- BunFile / write / stdio ------------------------------------------------------------------
const MIME = {
  js: "text/javascript;charset=utf-8", mjs: "text/javascript;charset=utf-8", cjs: "text/javascript;charset=utf-8",
  json: "application/json;charset=utf-8", txt: "text/plain;charset=utf-8", html: "text/html;charset=utf-8",
  htm: "text/html;charset=utf-8", css: "text/css;charset=utf-8", csv: "text/csv;charset=utf-8",
  xml: "text/xml;charset=utf-8", md: "text/markdown;charset=utf-8", png: "image/png", jpg: "image/jpeg",
  jpeg: "image/jpeg", gif: "image/gif", svg: "image/svg+xml", webp: "image/webp", wasm: "application/wasm",
  pdf: "application/pdf", zip: "application/zip", gz: "application/gzip", mp3: "audio/mpeg", mp4: "video/mp4",
  woff: "font/woff", woff2: "font/woff2", ttf: "font/ttf", ico: "image/vnd.microsoft.icon",
};
function mimeOf(p) {
  const ext = (String(p).split(".").pop() || "").toLowerCase();
  return MIME[ext] || "application/octet-stream";
}
function resolvePathArg(p) {
  if (p instanceof URL) return nodeUrl.fileURLToPath(p);
  if (typeof p === "string" && p.startsWith("file://")) return nodeUrl.fileURLToPath(p);
  return String(p);
}

class FileSink {
  constructor(path) { this._path = path; this._chunks = []; this._started = false; }
  write(chunk) { const u = toU8(chunk); this._chunks.push(u); return u.length; }
  _writeAll(flag) {
    const buf = Buffer.concat(this._chunks.map((c) => Buffer.from(c)));
    if (flag === "append" && this._started) nodeFs.appendFileSync(this._path, buf);
    else nodeFs.writeFileSync(this._path, buf);
    this._started = true;
    this._chunks = [];
    return buf.length;
  }
  flush() { return this._writeAll(this._started ? "append" : "write"); }
  end() { return this._writeAll(this._started ? "append" : "write"); }
}

class BunFile {
  constructor(path, options) {
    this._path = resolvePathArg(path);
    this._type = options && options.type;
  }
  get name() { return this._path; }
  get size() { try { return nodeFs.statSync(this._path).size; } catch { return 0; } }
  get type() { return this._type || mimeOf(this._path); }
  get lastModified() { try { return nodeFs.statSync(this._path).mtimeMs; } catch { return 0; } }
  async exists() { return nodeFs.existsSync(this._path); }
  async stat() { return nodeFs.statSync(this._path); }
  async text() { return nodeFs.readFileSync(this._path, "utf8"); }
  async json() { return JSON.parse(await this.text()); }
  async arrayBuffer() {
    const b = Buffer.from(nodeFs.readFileSync(this._path));
    return b.buffer.slice(b.byteOffset, b.byteOffset + b.byteLength);
  }
  async bytes() { return new Uint8Array(nodeFs.readFileSync(this._path)); }
  async formData() {
    return new Response(new Uint8Array(nodeFs.readFileSync(this._path)), { headers: { "content-type": this.type } }).formData();
  }
  stream(chunkSize) {
    const read = __node.bunReader(this._path, chunkSize);
    return new ReadableStream({
      pull(controller) {
        const chunk = read();
        if (chunk === null) controller.close();
        else controller.enqueue(chunk);
      },
      cancel() { read(true); },
    });
  }
  slice(start, end, type) {
    const bytes = new Uint8Array(nodeFs.readFileSync(this._path));
    return new Blob([bytes.slice(start, end)], { type: type || this._type });
  }
  writer() { return new FileSink(this._path); }
  async write(data) { return write(this._path, data); }
  async delete() { nodeFs.unlinkSync(this._path); }
  async unlink() { nodeFs.unlinkSync(this._path); }
}

function file(path, options) {
  return new BunFile(path, options);
}

async function write(dest, data) {
  if (dest instanceof globalThis.__lumenS3.S3File) return dest.write(data);
  const path = dest instanceof BunFile ? dest._path : resolvePathArg(dest);
  let bytes;
  if (typeof data === "string") bytes = Buffer.from(data, "utf8");
  else if (data instanceof BunFile) {
    if (path.includes("\0") || data._path.includes("\0")) {
      throw Object.assign(new TypeError("Path must not contain null bytes"), {code: "ERR_INVALID_ARG_VALUE"});
    }
    return new Promise((resolve, reject) => {
      __node.bunCopy(data._path, path, (error, count) => error ? reject(error) : resolve(count));
    });
  }
  else if (typeof Blob !== "undefined" && data instanceof Blob) bytes = Buffer.from(new Uint8Array(await data.arrayBuffer()));
  else if (typeof Response !== "undefined" && data instanceof Response) bytes = Buffer.from(new Uint8Array(await data.arrayBuffer()));
  else if (data instanceof ArrayBuffer || ArrayBuffer.isView(data)) bytes = Buffer.from(toU8(data));
  else if (Array.isArray(data)) bytes = Buffer.concat(data.map((d) => Buffer.from(toU8(d))));
  else throw new TypeError("Unsupported data for Bun.write");
  nodeFs.writeFileSync(path, bytes);
  return bytes.length;
}

function makeStdioWriter(nodeStream, fd) {
  const f = new BunFile(`/dev/fd/${fd}`, {});
  f.write = (data) => {
    const u = toU8(data);
    if (nodeStream && typeof nodeStream.write === "function") nodeStream.write(Buffer.from(u));
    return u.length;
  };
  f.writer = () => ({
    write: f.write,
    flush() { return 0; },
    end() { return 0; },
  });
  return f;
}
const stdout = makeStdioWriter(proc.stdout, 1);
const stderr = makeStdioWriter(proc.stderr, 2);
const stdin = (() => {
  const f = new BunFile("/dev/fd/0", {});
  f.text = async () => new Promise((resolve) => {
    if (!proc.stdin || typeof proc.stdin.on !== "function") return resolve("");
    const chunks = [];
    proc.stdin.on("data", (c) => chunks.push(Buffer.from(c)));
    proc.stdin.on("end", () => resolve(Buffer.concat(chunks).toString("utf8")));
    if (typeof proc.stdin.resume === "function") proc.stdin.resume();
  });
  f.stream = () => new ReadableStream({
    start(c) {
      if (!proc.stdin || typeof proc.stdin.on !== "function") return c.close();
      proc.stdin.on("data", (d) => c.enqueue(new Uint8Array(Buffer.from(d))));
      proc.stdin.on("end", () => c.close());
      if (typeof proc.stdin.resume === "function") proc.stdin.resume();
    },
  });
  return f;
})();

// ---- Glob -------------------------------------------------------------------------------------
// Anchored regex compilation for a glob (** crosses separators, * does not), and a recursive
// directory walk over node:fs (lumen's fs has no globSync, so this is a from-scratch scanner).
function globToRegExp(glob) {
  let re = "^";
  for (let i = 0; i < glob.length; i++) {
    const c = glob[i];
    if (c === "*") {
      if (glob[i + 1] === "*") { i++; if (glob[i + 1] === "/") { i++; re += "(?:.*/)?"; } else re += ".*"; }
      else re += "[^/]*";
    } else if (c === "?") re += "[^/]";
    else if (c === ".") re += "\\.";
    else if ("+^${}()|[]\\".includes(c)) re += "\\" + c;
    else if (c === "{") re += "(?:";
    else if (c === "}") re += ")";
    else if (c === ",") re += "|";
    else re += c;
  }
  return new RegExp(re + "$");
}
class Glob {
  constructor(pattern) { this.pattern = String(pattern); this._re = globToRegExp(this.pattern); }
  _scanArray(options) {
    const cwd = typeof options === "string" ? options : (options && options.cwd) || proc.cwd();
    const onlyFiles = !options || options.onlyFiles !== false;
    const dot = !!(options && options.dot);
    const results = [];
    const walk = (dir, rel) => {
      let entries;
      try { entries = nodeFs.readdirSync(dir); } catch { return; }
      for (const name of entries) {
        if (!dot && name.startsWith(".")) continue;
        const full = nodePath.join(dir, name);
        const relPath = rel ? rel + "/" + name : name;
        let st;
        try { st = nodeFs.statSync(full); } catch { continue; }
        if (st.isDirectory()) {
          if (!onlyFiles && this._re.test(relPath)) results.push(relPath);
          walk(full, relPath);
        } else if (this._re.test(relPath)) {
          results.push(relPath);
        }
      }
    };
    walk(cwd, "");
    return results;
  }
  scanSync(options) { return this._scanArray(options); }
  async *scan(options) { for (const p of this._scanArray(options)) yield p; }
  match(str) { return this._re.test(String(str)); }
}

// ---- $ shell ----------------------------------------------------------------------------------
// Real, over child_process (sh -c). Async; supports .text()/.json()/.quiet()/.cwd()/.env()/.nothrow().
// Caveat: interpolated values are shell-quoted with single quotes; no streaming; runs via /bin/sh.
function shellQuote(v) {
  if (Array.isArray(v)) return v.map(shellQuote).join(" ");
  if (v instanceof BunFile) return "'" + v._path.replace(/'/g, "'\\''") + "'";
  const s = String(v);
  return "'" + s.replace(/'/g, "'\\''") + "'";
}
class ShellPromise {
  constructor(cmd) {
    this._cmd = cmd; this._quiet = false; this._nothrow = false;
    this._cwd = undefined; this._env = undefined; this._promise = null;
  }
  quiet() { this._quiet = true; return this; }
  nothrow() { this._nothrow = true; return this; }
  cwd(dir) { this._cwd = dir; return this; }
  env(e) { this._env = e; return this; }
  _run() {
    if (this._promise) return this._promise;
    this._promise = new Promise((resolve, reject) => {
      nodeChild.exec(this._cmd, { cwd: this._cwd, env: this._env, encoding: "buffer" }, (err, so, se) => {
        const stdout = Buffer.from(so || []);
        const stderr = Buffer.from(se || []);
        const exitCode = err ? (typeof err.code === "number" ? err.code : 1) : 0;
        const result = {
          stdout, stderr, exitCode,
          text: (enc) => stdout.toString(enc || "utf8"),
          json: () => JSON.parse(stdout.toString("utf8")),
          arrayBuffer: () => stdout.buffer.slice(stdout.byteOffset, stdout.byteOffset + stdout.byteLength),
          blob: () => new Blob([stdout]),
          bytes: () => new Uint8Array(stdout),
        };
        if (exitCode !== 0 && !this._nothrow) {
          const e = new Error(`Command "${this._cmd}" failed with exit code ${exitCode}\n${stderr.toString("utf8")}`);
          e.exitCode = exitCode; e.stdout = stdout; e.stderr = stderr;
          return reject(e);
        }
        resolve(result);
      });
    });
    return this._promise;
  }
  then(a, b) { return this._run().then(a, b); }
  catch(b) { return this._run().catch(b); }
  finally(f) { return this._run().finally(f); }
  async text(enc) { return (await this._run()).stdout.toString(enc || "utf8"); }
  async json() { return JSON.parse(await this.text()); }
  async arrayBuffer() { const r = await this._run(); return r.stdout.buffer.slice(r.stdout.byteOffset, r.stdout.byteOffset + r.stdout.byteLength); }
  async blob() { return new Blob([(await this._run()).stdout]); }
  async bytes() { return new Uint8Array((await this._run()).stdout); }
  async lines() { return (await this.text()).split("\n"); }
}
function $(strings, ...values) {
  if (!Array.isArray(strings)) throw new TypeError("Bun.$ must be used as a template tag");
  let cmd = "";
  for (let i = 0; i < strings.length; i++) {
    cmd += strings[i];
    if (i < values.length) cmd += shellQuote(values[i]);
  }
  return new ShellPromise(cmd);
}
$.escape = shellQuote;
$.braces = (pattern) => [String(pattern)];

// ---- spawn / spawnSync ------------------------------------------------------------------------
function nodeReadableToWebStream(readable) {
  if (!readable) return null;
  return new ReadableStream({
    start(controller) {
      readable.on("data", (chunk) => controller.enqueue(new Uint8Array(Buffer.from(chunk))));
      readable.on("end", () => { try { controller.close(); } catch { /* already closed */ } });
      readable.on("error", (e) => controller.error(e));
    },
  });
}
function normalizeSpawnArgs(cmd, options) {
  let argv, opts;
  if (Array.isArray(cmd)) { argv = cmd.map(String); opts = options || {}; }
  else if (cmd && typeof cmd === "object") { opts = cmd; argv = (cmd.cmd || []).map(String); }
  else { argv = [String(cmd)]; opts = options || {}; }
  if (!argv.length) throw new TypeError("Bun.spawn requires a non-empty command");
  return { file: argv[0], args: argv.slice(1), opts };
}
function spawn(cmd, options) {
  const { file, args, opts } = normalizeSpawnArgs(cmd, options);
  const child = nodeChild.spawn(file, args, {
    cwd: opts.cwd,
    env: opts.env,
    stdio: [
      opts.stdin === "inherit" ? "inherit" : opts.stdin === "ignore" ? "ignore" : "pipe",
      opts.stdout === "inherit" ? "inherit" : opts.stdout === "ignore" ? "ignore" : "pipe",
      opts.stderr === "inherit" ? "inherit" : opts.stderr === "ignore" ? "ignore" : "pipe",
    ],
  });
  let exitResolve;
  const exited = new Promise((r) => { exitResolve = r; });
  const proc2 = {
    pid: child.pid,
    exitCode: null,
    signalCode: null,
    killed: false,
    stdin: child.stdin || null,
    stdout: nodeReadableToWebStream(child.stdout),
    stderr: nodeReadableToWebStream(child.stderr),
    exited,
    kill(signal) { this.killed = true; child.kill(signal); },
    ref() {},
    unref() {},
  };
  child.on("exit", (code, sig) => { proc2.exitCode = code; proc2.signalCode = sig; });
  child.on("close", (code, sig) => { proc2.exitCode = code; proc2.signalCode = sig; exitResolve(code); });
  child.on("error", () => { exitResolve(1); });
  if (opts.onExit) exited.then((code) => opts.onExit(proc2, code, proc2.signalCode, undefined));
  return proc2;
}
function spawnSync(cmd, options) {
  const { file, args, opts } = normalizeSpawnArgs(cmd, options);
  const input = opts.stdin != null && (typeof opts.stdin === "string" || ArrayBuffer.isView(opts.stdin))
    ? Buffer.from(toU8(opts.stdin)) : undefined;
  const r = nodeChild.spawnSync(file, args, { cwd: opts.cwd, env: opts.env, input });
  const stdout = Buffer.from(r.stdout || []);
  const stderr = Buffer.from(r.stderr || []);
  const exitCode = r.status == null ? 0 : r.status;
  return {
    exitCode,
    stdout,
    stderr,
    success: exitCode === 0,
    pid: r.pid || 0,
    signalCode: r.signal || null,
    resourceUsage: {},
  };
}

// ---- serve (Bun HTTP server over Lumen.serve) -------------------------------------------------
// Bun.serve({ fetch, port, hostname, websocket }) → a server object. The fetch handler gets
// (request, server) and returns a Response, matching Lumen.serve's WinterCG dispatch. WebSocket
// upgrade is real: server.upgrade(req, { data, headers }) hands the accepted socket to the native
// RFC 6455 machinery (Lumen.upgradeWebSocket), and the `websocket` handlers {open, message, close}
// drive Bun-shaped ServerWebSocket objects with send/close/terminate + in-process pub/sub
// (subscribe/publish topic map, shared with server.publish). Caveats vs Bun: no backpressure
// (send never returns -1 and `drain` never fires), no permessage-deflate, ping/pong handlers are
// not called (pings are answered at the protocol layer), and per-route `routes` config is not
// supported.
function serve(options) {
  options = options || {};
  let fetchHandler = options.fetch;
  let wsHandlers = options.websocket;
  if (typeof fetchHandler !== "function") throw new TypeError("Bun.serve requires a `fetch` handler function");
  let server;

  // ---- WebSocket support (over Lumen.upgradeWebSocket) ----
  const topics = new Map(); // topic -> Set<ServerWebSocket>
  const liveSockets = new Set();
  const binaryTypeOf = () => (wsHandlers && wsHandlers.binaryType) || "nodebuffer";
  const toBinary = (u8) => {
    const t = binaryTypeOf();
    if (t === "arraybuffer") return u8.buffer.slice(u8.byteOffset, u8.byteOffset + u8.byteLength);
    if (t === "uint8array") return u8;
    return Buffer.from(u8.buffer, u8.byteOffset, u8.byteLength); // "nodebuffer" (Bun's default)
  };
  const call = (name, ...args) => {
    if (wsHandlers && typeof wsHandlers[name] === "function") {
      try { wsHandlers[name](...args); } catch (err) { console.error(err); }
    }
  };
  const publishTo = (topic, data, except) => {
    const subs = topics.get(String(topic));
    if (!subs || subs.size === 0) return 0;
    const bytes = typeof data === "string" ? Buffer.byteLength(data) : toU8(data).byteLength;
    let sent = 0;
    for (const peer of subs) {
      if (peer === except) continue;
      if (peer.readyState === 1) { peer._handle.send(typeof data === "string" ? data : toU8(data)); sent++; }
    }
    return sent ? bytes : 0;
  };
  const makeServerWebSocket = (handle, data) => {
    const ws = {
      data,
      remoteAddress: handle.remoteAddress,
      readyState: 1, // OPEN (the 101 is written before upgrade() returns)
      get binaryType() { return binaryTypeOf(); },
      send(payload, _compress) {
        if (ws.readyState !== 1) return 0;
        const out = typeof payload === "string" ? payload : toU8(payload);
        const ok = handle.send(out);
        return ok ? (typeof out === "string" ? Buffer.byteLength(out) : out.byteLength) : 0;
      },
      sendText(s, compress) { return ws.send(String(s), compress); },
      sendBinary(b, compress) { return ws.send(toU8(b), compress); },
      close(code, reason) {
        if (ws.readyState >= 2) return;
        ws.readyState = 2; // CLOSING; the peer's echo (or socket teardown) fires the close event
        handle.close(code, reason);
        // Bun reports CLOSED immediately after a local close().
        ws.readyState = 3;
      },
      terminate() { ws.readyState = 3; handle.terminate(); },
      subscribe(topic) {
        topic = String(topic);
        let set = topics.get(topic);
        if (!set) topics.set(topic, (set = new Set()));
        set.add(ws);
      },
      unsubscribe(topic) {
        const set = topics.get(String(topic));
        if (set) { set.delete(ws); if (set.size === 0) topics.delete(String(topic)); }
      },
      isSubscribed(topic) {
        const set = topics.get(String(topic));
        return !!set && set.has(ws);
      },
      // ws.publish excludes the publisher itself (server.publish includes everyone).
      publish(topic, payload, _compress) { return publishTo(topic, payload, ws); },
      publishText(topic, s) { return ws.publish(topic, String(s)); },
      publishBinary(topic, b) { return ws.publish(topic, toU8(b)); },
      ping() { return 0; }, // protocol-layer pings aren't exposed; accepted as a no-op
      pong() { return 0; },
      cork(cb) { return typeof cb === "function" ? cb(ws) : undefined; },
      _handle: handle,
    };
    return ws;
  };

  const lu = globalThis.Lumen.serve((request, info) => fetchHandler(request, server), {
    hostname: typeof options.hostname === "string" ? options.hostname : "0.0.0.0",
    port: typeof options.port === "number" ? options.port : 3000,
    onError: typeof options.error === "function" ? options.error : undefined,
  });
  server = {
    port: lu.port,
    hostname: lu.hostname,
    development: !!options.development,
    get pendingRequests() { return lu.pendingRequests; },
    get pendingWebSockets() { return liveSockets.size; },
    get url() { return new URL(`http://${lu.hostname}:${lu.port}/`); },
    stop(closeActive) {
      const finished = lu.shutdown();
      if (closeActive) {
        lu.closeAllConnections();
        for (const ws of liveSockets) ws.terminate();
      }
      return finished;
    },
    reload(newOptions) {
      if (newOptions && typeof newOptions.fetch === "function") fetchHandler = newOptions.fetch;
      if (newOptions && newOptions.websocket) wsHandlers = newOptions.websocket;
      return server;
    },
    fetch(req) { return fetchHandler(typeof req === "string" ? new Request(req) : req, server); },
    ref() { lu.ref(); return server; },
    unref() { lu.unref(); return server; },
    requestIP(request) {
      if (arguments.length === 0) throw new TypeError("Missing Request object");
      if (!(request instanceof Request)) throw new TypeError("Expected Request object");
      return lu[Symbol.for("lumen.http.requestPeer")](request);
    },
    // server.publish(topic, data): every subscriber, including the would-be publisher.
    publish(topic, data, _compress) { return publishTo(topic, data, null); },
    subscriberCount(topic) { const s = topics.get(String(topic)); return s ? s.size : 0; },
    upgrade(request, opts = {}) {
      if (!wsHandlers || typeof wsHandlers !== "object") {
        const err = new TypeError('To enable websocket support, set the "websocket" object in Bun.serve({})');
        err.code = "ERR_INVALID_ARG_TYPE";
        throw err;
      }
      const handle = globalThis.Lumen.upgradeWebSocket(request, { headers: opts.headers });
      if (!handle) return false; // not a WebSocket handshake
      const ws = makeServerWebSocket(handle, opts.data);
      liveSockets.add(ws);
      handle.onmessage = (payload, isBinary) => call("message", ws, isBinary ? toBinary(payload) : payload);
      handle.onclose = (code, reason) => {
        ws.readyState = 3;
        liveSockets.delete(ws);
        for (const set of topics.values()) set.delete(ws);
        call("close", ws, code, reason);
      };
      // Bun fires open() asynchronously, after the fetch handler returns.
      queueMicrotask(() => call("open", ws));
      return true;
    },
  };
  return server;
}

// ---- dns (subset Bun exposes, over node dns.promises) -----------------------------------------
const dns = {
  async lookup(hostname, options) {
    const opts = typeof options === "number" ? { family: options } : (options || {});
    const res = await nodeDns.promises.lookup(String(hostname), { all: true, family: opts.family || 0 });
    const arr = Array.isArray(res) ? res : [res];
    return arr.map((r) => ({ address: r.address, family: r.family }));
  },
  prefetch() {},
  getCacheStats() { return { cacheHitsCompleted: 0, cacheHitsInflight: 0, cacheMisses: 0, size: 0, errors: 0, totalCount: 0 }; },
};

// ---- resolve / resolveSync (over the module resolver) -----------------------------------------
function makeResolver(specifier, parent, options) {
  const Module = __builtins.get("module");
  if (!Module || typeof Module.createRequire !== "function") {
    throw new Error("module resolver unavailable");
  }
  let from = parent ? resolvePathArg(parent) : proc.cwd() + "/";
  if (!from.endsWith("/") && nodeFs.existsSync(from)) {
    try { if (nodeFs.statSync(from).isDirectory()) from += "/"; } catch { /* treat as file */ }
  }
  const anchor = from.endsWith("/") ? from + "__resolver__.js" : from;
  const req = Module.createRequire(anchor);
  const conditions = options?.conditions;
  if (conditions !== undefined && (!Array.isArray(conditions) || conditions.some(key => typeof key !== "string"))) {
    throw new TypeError("conditions must be an array of strings");
  }
  return req.resolve(String(specifier), {conditions});
}
function resolveSync(specifier, parent, options) { return makeResolver(specifier, parent, options); }
function resolve(specifier, parent, options) {
  return new Promise((res, rej) => {
    try { res(makeResolver(specifier, parent, options)); } catch (e) { rej(e); }
  });
}

// ---- inspect ----------------------------------------------------------------------------------
const inspect = (value, options) => nodeUtil.inspect(value, options);
inspect.custom = nodeUtil.inspect.custom;
inspect.table = (data, properties, options) => nodeUtil.inspect(data, options);

// ---- color ------------------------------------------------------------------------------------
// Real conversions for the deterministic output formats (hex/HEX/number/{rgb}/{rgba}/[rgb]/[rgba]
// /ansi-16m). css is best-effort (returns hex; Bun may minify to a named color). Palette-mapped
// ansi-256 / ansi-16 use Bun's own nearest-color search, so they honestly throw rather than emit a
// different index. Returns null for unparseable input, like Bun.
const NAMED = {
  black: [0, 0, 0], white: [255, 255, 255], red: [255, 0, 0], green: [0, 128, 0], blue: [0, 0, 255],
  yellow: [255, 255, 0], cyan: [0, 255, 255], magenta: [255, 0, 255], gray: [128, 128, 128],
  grey: [128, 128, 128], silver: [192, 192, 192], maroon: [128, 0, 0], olive: [128, 128, 0],
  lime: [0, 255, 0], aqua: [0, 255, 255], teal: [0, 128, 128], navy: [0, 0, 128], fuchsia: [255, 0, 255],
  purple: [128, 0, 128], orange: [255, 165, 0], pink: [255, 192, 203], brown: [165, 42, 42],
  gold: [255, 215, 0], indigo: [75, 0, 130], violet: [238, 130, 238], rebeccapurple: [102, 51, 153],
  transparent: [0, 0, 0, 0], coral: [255, 127, 80], salmon: [250, 128, 114], khaki: [240, 230, 140],
  crimson: [220, 20, 60], tomato: [255, 99, 71], turquoise: [64, 224, 208], tan: [210, 180, 140],
  skyblue: [135, 206, 235], royalblue: [65, 105, 225], steelblue: [70, 130, 180], slategray: [112, 128, 144],
  darkred: [139, 0, 0], darkgreen: [0, 100, 0], darkblue: [0, 0, 139], lightgray: [211, 211, 211],
  lightgrey: [211, 211, 211], lightblue: [173, 216, 230], lightgreen: [144, 238, 144],
  hotpink: [255, 105, 180], chocolate: [210, 105, 30], beige: [245, 245, 220], ivory: [255, 255, 240],
};
function parseColor(input) {
  if (input && typeof input === "object" && !Array.isArray(input)) {
    const r = input.r ?? 0, g = input.g ?? 0, b = input.b ?? 0, a = input.a ?? 1;
    return [r & 255, g & 255, b & 255, a];
  }
  if (Array.isArray(input)) {
    return [input[0] & 255, input[1] & 255, input[2] & 255, input[3] == null ? 1 : (input[3] > 1 ? input[3] / 255 : input[3])];
  }
  if (typeof input === "number") {
    return [(input >> 16) & 255, (input >> 8) & 255, input & 255, 1];
  }
  let s = String(input).trim().toLowerCase();
  if (NAMED[s]) { const n = NAMED[s]; return [n[0], n[1], n[2], n[3] == null ? 1 : n[3]]; }
  if (s[0] === "#") {
    s = s.slice(1);
    if (s.length === 3) return [parseInt(s[0] + s[0], 16), parseInt(s[1] + s[1], 16), parseInt(s[2] + s[2], 16), 1];
    if (s.length === 4) return [parseInt(s[0] + s[0], 16), parseInt(s[1] + s[1], 16), parseInt(s[2] + s[2], 16), parseInt(s[3] + s[3], 16) / 255];
    if (s.length === 6) return [parseInt(s.slice(0, 2), 16), parseInt(s.slice(2, 4), 16), parseInt(s.slice(4, 6), 16), 1];
    if (s.length === 8) return [parseInt(s.slice(0, 2), 16), parseInt(s.slice(2, 4), 16), parseInt(s.slice(4, 6), 16), parseInt(s.slice(6, 8), 16) / 255];
    return null;
  }
  const m = /^rgba?\(\s*([\d.]+)[\s,]+([\d.]+)[\s,]+([\d.]+)\s*(?:[,/]\s*([\d.]+%?)\s*)?\)$/.exec(s);
  if (m) {
    let a = 1;
    if (m[4] != null) a = m[4].endsWith("%") ? parseFloat(m[4]) / 100 : parseFloat(m[4]);
    return [Math.round(+m[1]) & 255, Math.round(+m[2]) & 255, Math.round(+m[3]) & 255, a];
  }
  return null;
}
const hex2 = (n) => (n & 255).toString(16).padStart(2, "0");
function color(input, format) {
  const c = parseColor(input);
  if (!c) return null;
  const [r, g, b, a] = c;
  switch (format || "css") {
    case "css": return `#${hex2(r)}${hex2(g)}${hex2(b)}`;
    case "hex": return `#${hex2(r)}${hex2(g)}${hex2(b)}`;
    case "HEX": return `#${hex2(r)}${hex2(g)}${hex2(b)}`.toUpperCase();
    case "number": return (r << 16) | (g << 8) | b;
    case "{rgb}": return { r, g, b };
    case "{rgba}": return { r, g, b, a };
    case "[rgb]": return [r, g, b];
    case "[rgba]": return [r, g, b, Math.round(a * 255)];
    case "ansi-16m":
    case "ansi_16m": return `\u001b[38;2;${r};${g};${b}m`;
    case "ansi":
    case "ansi-16":
    case "ansi-256":
      // Bun disables ANSI when the stream is not a TTY; with palette mapping unavailable we cannot
      // reproduce Bun's exact index, so mirror the disabled case.
      return "";
    default:
      throw new Error(`Bun.color: unsupported output format "${format}"`);
  }
}

// ---- TOML -------------------------------------------------------------------------------------
// One left-to-right cursor over the document. Every key goes through `keyPath` and every string
// through `string`, so quoting, escapes and comments mean the same thing in table headers, dotted
// keys, inline tables, arrays and values that span lines. Malformed structure throws Bun's
// SyntaxError message. Number and date syntax is not validated: datetimes stay strings, and a bare
// token that is not a known scalar is returned as text.
function tomlScalar(tok) {
  if (tok === "true") return true;
  if (tok === "false") return false;
  const noUnd = tok.replace(/_/g, "");
  if (/^[+-]?\d+$/.test(noUnd)) return parseInt(noUnd, 10);
  if (/^0x[0-9a-fA-F]+$/.test(noUnd)) return parseInt(noUnd, 16);
  if (/^0o[0-7]+$/.test(noUnd)) return parseInt(noUnd.slice(2), 8);
  if (/^0b[01]+$/.test(noUnd)) return parseInt(noUnd.slice(2), 2);
  if (/^[+-]?(\d+\.\d*|\.\d+|\d+)([eE][+-]?\d+)?$/.test(noUnd) && /[.eE]/.test(noUnd)) return parseFloat(noUnd);
  if (/^[+-]?inf$/.test(tok)) return tok[0] === "-" ? -Infinity : Infinity;
  if (/^[+-]?nan$/.test(tok)) return NaN;
  return tok;
}
const TOML_ESCAPES = { b: "\b", t: "\t", n: "\n", f: "\f", r: "\r", e: "\x1b", '"': '"', "\\": "\\" };
const TOML_HEX_ESCAPES = { x: [2, "A hex"], u: [4, "A Unicode"], U: [8, "A Unicode"] };
function parseTOML(src) {
  const s = String(src).replace(/^\ufeff/, "").replace(/\r\n/g, "\n");
  let i = 0;
  // How each table came to be, which decides what may add to it later: "implied" by a longer header,
  // "header", "dotted" key, or "inline". Arrays made by [[header]] are in `tableArrays`.
  const origin = new Map(), tableArrays = new Set();

  const fail = (msg) => { throw new SyntaxError("TOML Parse error: " + msg); };
  if (s.includes("\r")) fail("Bare carriage return is not allowed; use \\r\\n or \\n");
  const show = (at) => {
    if (at >= s.length) return "end of file";
    const c = s.codePointAt(at);
    if (c > 0x20 && c < 0x7f) return `'${s[at]}'`;
    // Bun names other characters by their first UTF-8 byte.
    const byte = c < 0x80 ? c : c < 0x800 ? 0xc0 | c >> 6 : c < 0x10000 ? 0xe0 | c >> 12 : 0xf0 | c >> 18;
    return `(0x${byte.toString(16).toUpperCase().padStart(2, "0")})`;
  };
  const blank = () => { while (s[i] === " " || s[i] === "\t") i++; };
  const comment = () => { if (s[i] === "#") { i = s.indexOf("\n", i); if (i < 0) i = s.length; } };
  const lines = () => { for (;;) { blank(); comment(); if (s[i] !== "\n") return; i++; } };
  const lineEnd = (what) => {
    blank();
    comment();
    if (i < s.length && s[i] !== "\n") fail("Expected a newline or end of file after a " + what);
  };

  function string(multiline) {
    const q = s[i], basic = q === '"', long = multiline && s.startsWith(q + q + q, i);
    i += long ? 3 : 1;
    if (long && s[i] === "\n") i++;
    let out = "", from = i;
    for (;;) {
      if (i >= s.length) fail("Unterminated string");
      const c = s[i];
      if (c === q) {
        if (!long) { out += s.slice(from, i++); return out; }
        let run = 1;
        while (s[i + run] === q) run++;
        // Up to two quotes may sit against the closing three.
        if (run > 5) fail("Too many quotes at the end of a multi-line string");
        i += run;
        if (run >= 3) return out + s.slice(from, i - 3);
      } else if (c === "\n" && !long) {
        fail(basic ? "Unterminated string; newlines must be escaped in basic strings"
          : "Unterminated string; literal strings cannot contain newlines");
      } else if (basic && c === "\\") {
        out += s.slice(from, i++) + escape(long);
        from = i;
      } else if ((c < " " && c !== "\t" && c !== "\n") || c === "\x7f") {
        fail(basic ? `Control character must be escaped in a string: ${show(i)}`
          : `Control character is not allowed in a literal string: ${show(i)}`);
      } else i++;
    }
  }
  // Decode the escape after a backslash. In a multi-line string a backslash at the end of a line
  // removes the newline and all leading whitespace after it.
  function escape(long) {
    if (i >= s.length) fail("Unterminated escape sequence");
    const c = s[i];
    if (Object.hasOwn(TOML_ESCAPES, c)) { i++; return TOML_ESCAPES[c]; }
    if (Object.hasOwn(TOML_HEX_ESCAPES, c)) {
      const [size, name] = TOML_HEX_ESCAPES[c], hex = s.slice(i + 1, i + 1 + size);
      if (hex.length < size || /[^0-9a-fA-F]/.test(hex)) fail(`${name} escape must be followed by exactly ${size} hex digits`);
      const code = parseInt(hex, 16);
      if (code > 0x10ffff || (code >= 0xd800 && code < 0xe000)) fail("Escaped code point must be a Unicode scalar value");
      i += 1 + size;
      return String.fromCodePoint(code);
    }
    const at = i;
    if (long) {
      blank();
      if (s[i] === "\n") { while (s[i] === "\n" || s[i] === " " || s[i] === "\t") i++; return ""; }
    }
    return fail(`Invalid escape sequence: ${show(at)}`);
  }

  // `a."b.c".d` as ["a", "b.c", "d"], leaving the cursor on whatever follows the key.
  function keyPath() {
    const path = [];
    for (;;) {
      blank();
      if (s[i] === '"' || s[i] === "'") path.push(string(false));
      else {
        const from = i;
        while (i < s.length && /[A-Za-z0-9_-]/.test(s[i])) i++;
        if (i === from) fail(`Expected a key but found ${show(i)}`);
        path.push(s.slice(from, i));
      }
      blank();
      if (s[i] !== ".") return path;
      i++;
    }
  }
  // Defining, not assigning, keeps a key named `__proto__` an ordinary key.
  const put = (table, key, value) => {
    Object.defineProperty(table, key, { value, writable: true, enumerable: true, configurable: true });
    return value;
  };
  const newTable = (how) => { const table = {}; origin.set(table, how); return table; };
  function keyValue(table) {
    const path = keyPath();
    if (s[i] !== "=") fail(`Expected '=' after a key but found ${show(i)}`);
    i++;
    blank();
    if (i >= s.length) fail("Missing value after '='");
    if (s[i] === "\n") fail("Missing value after '='; values must be on the same line");
    const last = path.pop(), v = value();
    for (const key of path) {
      if (!Object.hasOwn(table, key)) table = put(table, key, newTable("dotted"));
      else {
        const how = origin.get(table[key]);
        if (!how) fail(`Cannot redefine key '${key}'`);
        if (how !== "dotted") fail(`Cannot extend table '${key}' with a dotted key`);
        table = table[key];
      }
    }
    if (Object.hasOwn(table, last)) fail(`Cannot redefine key '${last}'`);
    put(table, last, v);
  }
  // Follow a [header] or [[header]] from the root and return the table it opens.
  function openTable(path, isArray) {
    const last = path.pop();
    let table = path.reduce((parent, key) => {
      if (!Object.hasOwn(parent, key)) return put(parent, key, newTable("implied"));
      const next = parent[key];
      if (tableArrays.has(next)) return next[next.length - 1];
      if (origin.get(next) === "inline") fail(`Cannot extend inline table '${key}'`);
      if (Array.isArray(next)) fail(`Cannot extend array '${key}'`);
      return origin.has(next) ? next : fail(`Cannot redefine key '${key}' as a table`);
    }, root);
    const old = Object.hasOwn(table, last) ? table[last] : undefined, how = origin.get(old);
    if (Array.isArray(old) && !tableArrays.has(old)) fail(`Cannot extend array '${last}'`);
    if (isArray) {
      if (how) fail(`Cannot redefine table '${last}' as an array of tables`);
      if (old !== undefined && !tableArrays.has(old)) fail(`Cannot redefine key '${last}' as an array of tables`);
      const list = old || put(table, last, []);
      tableArrays.add(list);
      table = newTable("header");
      list.push(table);
      return table;
    }
    if (old === undefined) return put(table, last, newTable("header"));
    if (tableArrays.has(old)) fail(`Cannot redefine array of tables '${last}' as a table`);
    if (!how) fail(`Cannot redefine key '${last}' as a table`);
    if (how !== "implied") fail(`Cannot redefine ${how === "inline" ? "inline table" : "table"} '${last}'`);
    origin.set(old, "header");
    return old;
  }

  function value() {
    const c = s[i];
    if (c === '"' || c === "'") return string(true);
    if (c === "[") {
      const arr = [];
      i++;
      for (lines(); s[i] !== "]"; lines()) {
        if (i >= s.length) fail("Unterminated array; expected ']'");
        arr.push(value());
        lines();
        if (s[i] === ",") i++;
        else if (s[i] !== "]") fail(`Expected ',' or ']' in an array but found ${show(i)}`);
      }
      i++;
      return arr;
    }
    if (c === "{") {
      const table = newTable("inline");
      i++;
      for (lines(); s[i] !== "}"; lines()) {
        if (i >= s.length) fail("Unterminated inline table; expected '}'");
        keyValue(table);
        lines();
        if (s[i] === ",") i++;
        else if (s[i] !== "}") fail(`Expected ',' or '}' in an inline table but found ${show(i)}`);
      }
      i++;
      return table;
    }
    const from = i;
    const bare = () => { while (i < s.length && !" \t\n,[]{}#\"'=".includes(s[i])) i++; };
    bare();
    if (i === from) fail(`Expected a value but found ${show(i)}`);
    // A date and a time may be separated by one space; Bun joins them with a T.
    if (/^\d{4}-\d{2}-\d{2}$/.test(s.slice(from, i)) && /^ \d{2}:/.test(s.slice(i, i + 4))) {
      const date = s.slice(from, i++), time = i;
      bare();
      return date + "T" + s.slice(time, i);
    }
    return tomlScalar(s.slice(from, i));
  }

  const root = newTable("header");
  let table = root;
  for (lines(); i < s.length; lines()) {
    if (s[i] !== "[") { keyValue(table); lineEnd("key/value pair"); continue; }
    const isArray = s[i + 1] === "[", close = isArray ? "]]" : "]";
    i += close.length;
    const path = keyPath();
    if (!s.startsWith(close, i)) {
      if (isArray && s[i] === "]") i++;
      fail(`Expected '${close}' to close ${isArray ? "an array-of-tables" : "a table"} header but found ${show(i)}`);
    }
    i += close.length;
    lineEnd("table header");
    table = openTable(path, isArray);
  }
  return root;
}
const TOML = { parse: parseTOML };

// ---- YAML -------------------------------------------------------------------------------------
// Block-style YAML subset: nested maps, block sequences, flow [..]/{..}, and scalar typing
// (int/float/bool/null/string). No anchors, tags, multi-doc, or block scalar folding. Covers the
// common config/data cases; documented as a subset.
function yamlUnquote(s) {
  s = s.trim();
  if ((s[0] === '"' && s[s.length - 1] === '"') || (s[0] === "'" && s[s.length - 1] === "'")) {
    const body = s.slice(1, -1);
    return s[0] === '"' ? body.replace(/\\n/g, "\n").replace(/\\t/g, "\t").replace(/\\"/g, '"').replace(/\\\\/g, "\\") : body.replace(/''/g, "'");
  }
  return s;
}
function yamlScalarPlain(s) {
  s = s.trim();
  if (s === "" || s === "~" || s === "null" || s === "Null" || s === "NULL") return null;
  if (s === "true" || s === "True" || s === "TRUE") return true;
  if (s === "false" || s === "False" || s === "FALSE") return false;
  if (/^[+-]?\d+$/.test(s)) return parseInt(s, 10);
  if (/^[+-]?(\d+\.\d*|\.\d+|\d+)([eE][+-]?\d+)?$/.test(s) && /[.eE]/.test(s)) return parseFloat(s);
  return yamlUnquote(s);
}
function yamlParseFlow(s, nextLine) {
  let i = 0;
  const ws = () => { while (i < s.length && /\s/.test(s[i])) i++; };
  // A flow sequence can span physical lines. Read another only while a
  // sequence is open, so a closed sequence leaves the next block key alone.
  function sequenceWhitespace() {
    ws();
    while (i >= s.length) {
      const line = nextLine();
      if (line === undefined) throw new SyntaxError("Unterminated YAML flow sequence");
      s = line;
      i = 0;
      ws();
    }
  }
  function val() {
    ws();
    if (s[i] === "[") {
      i++;
      const items = [];
      for (;;) {
        sequenceWhitespace();
        if (s[i] === "]") { i++; return items; }
        items.push(val());
        sequenceWhitespace();
        if (s[i] === "]") { i++; return items; }
        if (s[i] !== ",") throw new SyntaxError("Expected ',' or ']' in YAML flow sequence");
        i++;
      }
    }
    if (s[i] === "{") {
      i++; const o = {}; ws();
      if (s[i] === "}") { i++; return o; }
      while (i < s.length) {
        ws(); let k = ""; while (i < s.length && s[i] !== ":" && s[i] !== "," && s[i] !== "}") k += s[i++];
        if (s[i] === ":") i++;
        o[yamlUnquote(k)] = val(); ws();
        if (s[i] === ",") { i++; continue; } if (s[i] === "}") { i++; break; } break;
      }
      return o;
    }
    if (s[i] === '"' || s[i] === "'") { const q = s[i++]; let r = ""; while (i < s.length && s[i] !== q) r += s[i++]; i++; return r; }
    let t = ""; while (i < s.length && !",]}".includes(s[i])) t += s[i++];
    return yamlScalarPlain(t);
  }
  return val();
}
function yamlFindColon(l) {
  let depth = 0, inS = null;
  for (let i = 0; i < l.length; i++) {
    const c = l[i];
    if (inS) { if (c === inS) inS = null; continue; }
    if (c === '"' || c === "'") inS = c;
    else if (c === "[" || c === "{") depth++;
    else if (c === "]" || c === "}") depth--;
    else if (c === ":" && depth === 0 && (i + 1 >= l.length || l[i + 1] === " ")) return i;
  }
  return -1;
}
function parseYAML(text) {
  const lines = [];
  for (const raw of String(text).split(/\r?\n/)) {
    const t = raw.replace(/\t/g, "  ");
    const trimmed = t.trim();
    if (trimmed === "" || trimmed[0] === "#" || trimmed === "---" || trimmed === "...") continue;
    lines.push(t);
  }
  let pos = 0;
  const indent = (l) => l.match(/^ */)[0].length;
  const nextLine = () => pos < lines.length ? lines[pos++] : undefined;
  function parseScalar(s) {
    s = s.trim();
    if (s[0] === "[" || s[0] === "{") return yamlParseFlow(s, nextLine);
    return yamlScalarPlain(s);
  }
  function parseNode(curIndent) {
    if (pos >= lines.length) return null;
    const ind = indent(lines[pos]);
    if (ind < curIndent) return null;
    if (lines[pos].trim()[0] === "[") return parseScalar(nextLine());
    if (lines[pos].trim()[0] === "-") {
      const arr = [];
      while (pos < lines.length && indent(lines[pos]) === ind && lines[pos].trim()[0] === "-") {
        let rest = lines[pos].trim().slice(1).trim();
        if (rest === "") { pos++; arr.push(parseNode(ind + 1)); }
        else if (yamlFindColon(rest) >= 0) { lines[pos] = " ".repeat(ind + 2) + rest; arr.push(parseNode(ind + 1)); }
        else { pos++; arr.push(parseScalar(rest)); }
      }
      return arr;
    }
    const map = {};
    while (pos < lines.length && indent(lines[pos]) === ind && lines[pos].trim()[0] !== "-") {
      const l = lines[pos].trim();
      const ci = yamlFindColon(l);
      if (ci < 0) { pos++; continue; }
      const key = yamlUnquote(l.slice(0, ci));
      const valStr = l.slice(ci + 1).trim();
      if (valStr === "") { pos++; const child = parseNode(ind + 1); map[key] = child === undefined ? null : child; }
      else { pos++; map[key] = parseScalar(valStr); }
    }
    return map;
  }
  return parseNode(0);
}
function stringifyYAML(value, indentLevel) {
  const pad = "  ".repeat(indentLevel || 0);
  if (value === null || value === undefined) return "null";
  if (typeof value !== "object") {
    if (typeof value === "string" && (value === "" || /[:#\-{}\[\],&*!|>'"%@`]/.test(value) || /^\s|\s$/.test(value))) return JSON.stringify(value);
    return String(value);
  }
  if (Array.isArray(value)) {
    if (value.length === 0) return "[]";
    return value.map((v) => `${pad}- ${typeof v === "object" && v !== null ? "\n" + stringifyYAML(v, (indentLevel || 0) + 1) : stringifyYAML(v, 0)}`).join("\n");
  }
  const keys = Object.keys(value);
  if (keys.length === 0) return "{}";
  return keys.map((k) => {
    const v = value[k];
    if (typeof v === "object" && v !== null) return `${pad}${k}:\n${stringifyYAML(v, (indentLevel || 0) + 1)}`;
    return `${pad}${k}: ${stringifyYAML(v, 0)}`;
  }).join("\n");
}
const YAML = { parse: parseYAML, stringify: (v) => stringifyYAML(v, 0) + "\n" };

// ---- gc / shrink / unsafe ---------------------------------------------------------------------
function gc(_force) { return __node.collectGarbage(); }
function shrink() {
  // A second complete cycle releases objects finalized by the first cycle.
  const first = __node.collectGarbage();
  return first + __node.collectGarbage();
}
let gcAggression = 0;
const unsafe = {
  arrayBufferToString(buf, offset, length) {
    const u = toU8(buf);
    return new TextDecoder().decode(offset != null ? u.subarray(offset, length != null ? offset + length : undefined) : u);
  },
  gcAggressionLevel(level) {
    const previous = gcAggression;
    if (level !== undefined) {
      level = Number(level);
      if (!Number.isFinite(level) || level < 0) throw new RangeError("gc aggression level must be a non-negative number");
      gcAggression = level;
    }
    return previous;
  },
  // This intentionally terminates the process, matching Bun's crash-testing primitive.
  segfault() { proc.kill(proc.pid, "SIGSEGV"); },
  mimallocDump() {
    const memory = proc.memoryUsage();
    const stats = __builtins.get("bun:jsc").heapStats();
    proc.stderr.write(`lumen heap: rss=${memory.rss} objects=${stats.objectCount} estimated=${stats.heapSize}\n`);
  },
};

// ---- password hashing -------------------------------------------------------------------------
function passwordAlgorithm(value) {
  const algorithm = String(value).toLowerCase();
  if (!["argon2id", "argon2i", "argon2d", "bcrypt"].includes(algorithm)) {
    throw new TypeError(`Unsupported password hashing algorithm '${algorithm}'`);
  }
  return algorithm;
}
function passwordOptions(options) {
  if (options === undefined) options = {};
  if (typeof options === "string") options = { algorithm: options };
  if (options === null || typeof options !== "object") {
    throw new TypeError("Bun.password options must be an object or algorithm string");
  }
  const algorithm = passwordAlgorithm(options.algorithm || "argon2id");
  const integer = (name, fallback, min, max) => {
    const value = options[name] === undefined ? fallback : options[name];
    if (!Number.isInteger(value) || value < min || value > max) {
      throw new RangeError(`${name} must be an integer between ${min} and ${max}`);
    }
    return value;
  };
  if (algorithm === "bcrypt") {
    return { algorithm, memoryCost: 0, timeCost: 0, cost: integer("cost", 10, 4, 31) };
  }
  return {
    algorithm,
    memoryCost: integer("memoryCost", 65536, 1, 0xffffffff),
    timeCost: integer("timeCost", 2, 1, 0xffffffff),
    cost: 0,
  };
}
function passwordHashSync(input, options) {
  const p = passwordOptions(options);
  return __password.hashSync(toU8(input), p.algorithm, p.memoryCost, p.timeCost, p.cost);
}
function passwordHash(input, options) {
  let p;
  let bytes;
  try {
    p = passwordOptions(options);
    bytes = toU8(input);
  } catch (error) {
    return Promise.reject(error);
  }
  return new Promise((resolve, reject) => {
    __password.hash(bytes, p.algorithm, p.memoryCost, p.timeCost, p.cost, resolve, reject);
  });
}
function passwordHashForVerification(hash, algorithm) {
  hash = String(hash);
  if (algorithm === undefined) return hash;
  const expected = passwordAlgorithm(algorithm);
  const matches = expected === "bcrypt"
    ? /^\$2[abxy]\$/.test(hash)
    : hash.startsWith("$" + expected + "$");
  if (!matches) throw new TypeError("Password hash does not match the requested algorithm");
  return hash;
}
function passwordVerifySync(input, hash, algorithm) {
  return __password.verifySync(toU8(input), passwordHashForVerification(hash, algorithm));
}
function passwordVerify(input, hash, algorithm) {
  let bytes;
  try {
    bytes = toU8(input);
    hash = passwordHashForVerification(hash, algorithm);
  } catch (error) {
    return Promise.reject(error);
  }
  return new Promise((resolve, reject) => __password.verify(bytes, hash, resolve, reject));
}
const password = {
  hash: passwordHash,
  verify: passwordVerify,
  hashSync: passwordHashSync,
  verifySync: passwordVerifySync,
};

// ---- honest throwing stubs (no backing engine capability) -------------------------------------
function secretOptions(options, needsValue) {
  if (!options || typeof options !== "object") throw new TypeError("Bun.secrets expects an options object");
  const service = String(options.service || ""), name = String(options.name || "");
  if (!service || !name) throw new TypeError("Bun.secrets service and name must be non-empty strings");
  const value = needsValue ? String(options.value === undefined ? "" : options.value) : undefined;
  return { service, name, value };
}
function secretCommand(action, options) {
  const item = secretOptions(options, action === "set");
  if (proc.platform === "darwin") {
    const command = "/usr/bin/security";
    const args = action === "get" ? ["find-generic-password", "-s", item.service, "-a", item.name, "-w"]
      : action === "set" ? ["add-generic-password", "-U", "-s", item.service, "-a", item.name, "-w", item.value]
      : ["delete-generic-password", "-s", item.service, "-a", item.name];
    const result = nodeChild.spawnSync(command, args);
    if (result.status === 0) return action === "get" ? Buffer.from(result.stdout).toString("utf8").replace(/\r?\n$/, "") : true;
    if ((action === "get" || action === "delete") && [44, 45].includes(result.status)) return action === "get" ? null : false;
    throw new Error(`macOS Keychain ${action} failed: ${Buffer.from(result.stderr || []).toString("utf8").trim()}`);
  }
  if (proc.platform === "linux") {
    const command = which("secret-tool");
    if (!command) throw new Error("Bun.secrets requires secret-tool and a Secret Service provider on Linux");
    const args = action === "get" ? ["lookup", "service", item.service, "name", item.name]
      : action === "set" ? ["store", `--label=${item.service}`, "service", item.service, "name", item.name]
      : ["clear", "service", item.service, "name", item.name];
    const result = nodeChild.spawnSync(command, args, action === "set" ? { input: item.value } : undefined);
    if (result.status === 0) return action === "get" ? Buffer.from(result.stdout).toString("utf8").replace(/\r?\n$/, "") || null : true;
    if (action === "get" || action === "delete") return action === "get" ? null : false;
    throw new Error(`Secret Service ${action} failed: ${Buffer.from(result.stderr || []).toString("utf8").trim()}`);
  }
  throw new Error(`Bun.secrets is not supported on ${proc.platform}`);
}
const secrets = {
  get: options => Promise.resolve().then(() => secretCommand("get", options)),
  set: options => Promise.resolve().then(() => secretCommand("set", options)),
  delete: options => Promise.resolve().then(() => secretCommand("delete", options)),
};
const csrfDefaultSecret = nodeCrypto.randomBytes(32);
function csrfEncoding(value) {
  value = value || "base64url";
  if (!["base64", "base64url", "hex"].includes(value)) throw new TypeError(`Unsupported CSRF encoding '${value}'`);
  return value;
}
function csrfAlgorithm(value) {
  value = String(value || "sha256").toLowerCase();
  if (!["sha256", "sha384", "sha512", "sha512-256"].includes(value)) {
    throw new Error(`Bun.CSRF algorithm '${value}' is not supported in lumen`);
  }
  return value;
}
function writeU64BE(buffer, offset, value) {
  value = Number(value);
  const high = Math.floor(value / 0x100000000);
  const low = value >>> 0;
  for (let i = 3; i >= 0; i--) buffer[offset + 3 - i] = (high >>> (i * 8)) & 0xff;
  for (let i = 3; i >= 0; i--) buffer[offset + 7 - i] = (low >>> (i * 8)) & 0xff;
}
function readU64BE(buffer, offset) {
  let high = 0, low = 0;
  for (let i = 0; i < 4; i++) high = high * 256 + buffer[offset + i];
  for (let i = 4; i < 8; i++) low = low * 256 + buffer[offset + i];
  return high * 0x100000000 + low;
}
const CSRF = {
  generate(secret, options = {}) {
    const algorithm = csrfAlgorithm(options.algorithm);
    const encoding = csrfEncoding(options.encoding);
    const expiresIn = options.expiresIn === undefined ? 86400000 : Number(options.expiresIn);
    if (!Number.isFinite(expiresIn) || expiresIn < 0) throw new RangeError("CSRF expiresIn must be a non-negative number");
    const header = Buffer.alloc(32);
    writeU64BE(header, 0, Date.now());
    header.set(nodeCrypto.randomBytes(16), 8);
    writeU64BE(header, 24, expiresIn);
    const key = secret === undefined ? csrfDefaultSecret : String(secret);
    const mac = nodeCrypto.createHmac(algorithm, key).update(header).digest();
    return Buffer.concat([header, mac]).toString(encoding);
  },
  verify(token, options = {}) {
    try {
      const algorithm = csrfAlgorithm(options.algorithm);
      const encoding = csrfEncoding(options.encoding);
      const bytes = Buffer.from(String(token), encoding);
      const digestLength = nodeCrypto.createHmac(algorithm, "").digest().length;
      if (bytes.length !== 32 + digestLength) return false;
      const header = bytes.subarray(0, 32);
      const key = options.secret === undefined ? csrfDefaultSecret : String(options.secret);
      const expected = nodeCrypto.createHmac(algorithm, key).update(header).digest();
      if (!nodeCrypto.timingSafeEqual(expected, bytes.subarray(32))) return false;
      const created = readU64BE(header, 0);
      const embeddedAge = readU64BE(header, 24);
      const maxAge = options.maxAge === undefined ? embeddedAge : Number(options.maxAge);
      return maxAge === 0 || (Date.now() >= created && Date.now() - created <= maxAge);
    } catch (_) {
      return false;
    }
  },
};

// ---- source transforms / builds ---------------------------------------------------------------
function sourceLoader(value, fallback = "js") {
  const loader = String(value || fallback).replace(/^\./, "").toLowerCase();
  if (!["js", "jsx", "ts", "tsx", "json", "text", "file"].includes(loader)) {
    throw new TypeError(`Unsupported loader '${loader}'`);
  }
  return loader;
}

function replaceDefines(source, define) {
  if (!define || typeof define !== "object") return source;
  const keys = Object.keys(define).sort((a, b) => b.length - a.length);
  if (!keys.length) return source;
  let out = "", i = 0, quote = "", lineComment = false, blockComment = false;
  const isWord = c => /[A-Za-z0-9_$]/.test(c || "");
  while (i < source.length) {
    const c = source[i], n = source[i + 1];
    if (lineComment) { out += c; i++; if (c === "\n") lineComment = false; continue; }
    if (blockComment) { out += c; i++; if (c === "*" && n === "/") { out += n; i++; blockComment = false; } continue; }
    if (quote) {
      out += c; i++;
      if (c === "\\" && i < source.length) out += source[i++];
      else if (c === quote) quote = "";
      continue;
    }
    if (c === "/" && n === "/") { out += "//"; i += 2; lineComment = true; continue; }
    if (c === "/" && n === "*") { out += "/*"; i += 2; blockComment = true; continue; }
    if (c === "'" || c === '"' || c === "`") { quote = c; out += c; i++; continue; }
    let matched = false;
    for (const key of keys) {
      if (!source.startsWith(key, i)) continue;
      if (isWord(key[0]) && isWord(source[i - 1])) continue;
      if (isWord(key[key.length - 1]) && isWord(source[i + key.length])) continue;
      out += String(define[key]); i += key.length; matched = true; break;
    }
    if (!matched) out += source[i++];
  }
  return out;
}

function scanImports(source) {
  const imports = [];
  const add = (path, kind) => imports.push({ path, kind });
  const patterns = [
    [/\bimport\s+(?:[^'";]*?\s+from\s*)?["']([^"']+)["']/g, "import-statement"],
    [/\bexport\s+[^'";]*?\s+from\s*["']([^"']+)["']/g, "import-statement"],
    [/\bimport\s*\(\s*["']([^"']+)["']\s*\)/g, "dynamic-import"],
    [/\brequire\s*\(\s*["']([^"']+)["']\s*\)/g, "require-call"],
    [/\brequire\.resolve\s*\(\s*["']([^"']+)["']\s*\)/g, "require-resolve"],
  ];
  for (const [pattern, kind] of patterns) {
    pattern.lastIndex = 0;
    let match;
    while ((match = pattern.exec(source))) add(match[1], kind);
  }
  return imports;
}

function scanExports(source) {
  const names = new Set();
  let match;
  const declarations = /\bexport\s+(?:default\s+)?(?:async\s+)?(?:class|function|const|let|var)\s+([A-Za-z_$][\w$]*)/g;
  while ((match = declarations.exec(source))) names.add(match[1]);
  if (/\bexport\s+default\b/.test(source)) names.add("default");
  const lists = /\bexport\s*\{([^}]*)\}/g;
  while ((match = lists.exec(source))) {
    for (const item of match[1].split(",")) {
      const parts = item.trim().split(/\s+as\s+/);
      if (parts[0]) names.add(parts[1] || parts[0]);
    }
  }
  return [...names];
}

class Transpiler {
  constructor(options = {}) {
    if (options === null || typeof options !== "object") throw new TypeError("Bun.Transpiler options must be an object");
    this.options = { ...options };
    this.loader = sourceLoader(options.loader, "js");
  }
  transformSync(input, loaderOrContext) {
    let source = typeof input === "string" ? input : new TextDecoder().decode(toU8(input));
    const context = typeof loaderOrContext === "string" ? { loader: loaderOrContext } : (loaderOrContext || {});
    const loader = sourceLoader(context.loader, this.loader);
    source = replaceDefines(source, { ...(this.options.define || {}), ...(context.define || {}) });
    if (loader === "ts" || loader === "tsx") source = globalThis.__lumenStripTypeScriptTypes(source);
    if (loader === "jsx" || loader === "tsx") source = __node.transformJsx(source, context.sourceFile);
    if (loader === "json") source = `export default ${source.trim()};`;
    if (loader === "text") source = `export default ${JSON.stringify(source)};`;
    return source;
  }
  transform(input, loaderOrContext) {
    return Promise.resolve().then(() => this.transformSync(input, loaderOrContext));
  }
  scan(input) {
    const source = typeof input === "string" ? input : new TextDecoder().decode(toU8(input));
    return { exports: scanExports(source), imports: scanImports(source) };
  }
  scanImports(input) { return this.scan(input).imports; }
}

function buildArtifact(contents, path, loader, kind = "entry-point") {
  const blob = new Blob([contents], { type: loader === "css" ? "text/css" : "text/javascript" });
  Object.defineProperties(blob, {
    path: { value: path, enumerable: true },
    loader: { value: loader, enumerable: true },
    kind: { value: kind, enumerable: true },
    hash: { value: nodeCrypto.createHash("sha256").update(contents).digest("hex").slice(0, 16), enumerable: true },
    sourcemap: { value: null, enumerable: true },
  });
  return blob;
}

async function build(options) {
  if (!options || typeof options !== "object") throw new TypeError("Bun.build expects an options object");
  const entries = options.entrypoints || options.entryPoints;
  if (!Array.isArray(entries) || entries.length === 0) throw new TypeError("Bun.build entrypoints must be a non-empty array");
  const outputs = [], logs = [];
  for (const entryValue of entries) {
    const entry = nodePath.resolve(String(entryValue));
    try {
      const extension = nodePath.extname(entry).slice(1).toLowerCase();
      const loader = sourceLoader(options.loader && options.loader[`.${extension}`], extension || "js");
      const transpiler = new Transpiler({ ...options, loader });
      let contents = transpiler.transformSync(nodeFs.readFileSync(entry, "utf8"), {sourceFile: entry});
      if (options.banner) contents = `${options.banner}\n${contents}`;
      if (options.footer) contents = `${contents}\n${options.footer}`;
      let outputPath = entry;
      if (options.outdir) {
        nodeFs.mkdirSync(options.outdir, { recursive: true });
        const extensionOut = ["ts", "tsx", "jsx"].includes(loader) ? ".js" : nodePath.extname(entry);
        outputPath = nodePath.join(options.outdir, `${nodePath.basename(entry, nodePath.extname(entry))}${extensionOut}`);
        nodeFs.writeFileSync(outputPath, contents);
      }
      outputs.push(buildArtifact(contents, outputPath, ["ts", "tsx", "jsx"].includes(loader) ? "js" : loader));
    } catch (error) {
      logs.push({ level: "error", message: String(error && error.message || error), position: null });
    }
  }
  return { success: logs.length === 0, outputs, logs };
}

function heapSnapshotData(v8 = false) {
  const objectCount = __node.heapObjectCount();
  const estimatedBytes = objectCount * 128;
  const graph = v8 ? __node.heapGraph() : null;
  return {
    snapshot: {
      meta: {
        node_fields: ["type", "name", "id", "self_size", "edge_count", "trace_node_id", "detachedness"],
        node_types: [["synthetic", "hidden", "string", "object", "code", "closure", "regexp", "number", "native", "symbol", "bigint"], "string", "number", "number", "number", "number", "number"],
        edge_fields: ["type", "name_or_index", "to_node"],
        edge_types: [["context", "element", "property", "internal", "hidden", "shortcut", "weak"], "string_or_number", "node"],
        trace_function_info_fields: ["function_id", "name", "script_name", "script_id", "line", "column"],
        trace_node_fields: ["id", "function_info_index", "count", "size", "children"],
        sample_fields: ["timestamp_us", "last_assigned_id"],
        location_fields: ["object_index", "script_id", "line", "column"],
      },
      node_count: graph ? graph[0].length / 7 : 1,
      edge_count: graph ? graph[1].length / 3 : 0,
      trace_function_count: 0,
      lumen_object_count: objectCount,
    },
    nodes: graph ? graph[0] : [0, 0, 1, estimatedBytes, 0, 0, 0],
    edges: graph ? graph[1] : [], trace_function_infos: [], trace_tree: [], samples: [], locations: [],
    strings: graph ? graph[2] : [`(Lumen heap: ${objectCount} live objects)`],
  };
}

function generateHeapSnapshot(format = "jsc", outputFormat) {
  if (format === "v8") {
    const json = JSON.stringify(heapSnapshotData(true));
    if (outputFormat === "arraybuffer") {
      const bytes = Buffer.from(json);
      return bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength);
    }
    return json;
  }
  if (format !== "jsc" && format !== undefined) throw new TypeError("heap snapshot format must be 'jsc' or 'v8'");
  const data = heapSnapshotData();
  return {
    version: 2,
    type: "Inspector",
    nodes: data.nodes,
    nodeClassNames: data.strings,
    edges: data.edges,
    edgeTypes: [],
    objectCount: data.snapshot.lumen_object_count,
  };
}
globalThis.__lumenGenerateHeapSnapshot = generateHeapSnapshot;

function mmap(path, options = {}) {
  if (options === null || typeof options !== "object") throw new TypeError("Bun.mmap options must be an object");
  const filePath = path instanceof URL ? nodeUrl.fileURLToPath(path) : String(path);
  const offset = options.offset === undefined ? 0 : Number(options.offset);
  if (!Number.isSafeInteger(offset) || offset < 0) throw new RangeError("mmap offset must be a non-negative integer");
  const size = nodeFs.statSync(filePath).size;
  const length = options.length === undefined ? size - offset : Number(options.length);
  if (!Number.isSafeInteger(length) || length < 0 || offset + length > size) throw new RangeError("mmap range is outside the file");
  const shared = options.shared !== false;
  const fd = nodeFs.openSync(filePath, shared ? "r+" : "r");
  const bytes = new Uint8Array(length);
  if (length) nodeFs.readSync(fd, bytes, 0, length, offset);
  let closed = false;
  const refresh = () => {
    if (!closed && length) nodeFs.readSync(fd, bytes, 0, length, offset);
  };
  const flush = () => {
    if (!closed && shared && length) nodeFs.writeSync(fd, bytes, 0, length, offset);
  };
  const mutators = new Set(["set", "fill", "copyWithin", "reverse", "sort"]);
  const numeric = key => typeof key === "string" && /^(?:0|[1-9]\d*)$/.test(key);
  const proxy = new Proxy(bytes, {
    get(target, key) {
      if (numeric(key)) {
        if (!closed) {
          const one = new Uint8Array(1);
          nodeFs.readSync(fd, one, 0, 1, offset + Number(key));
          target[Number(key)] = one[0];
        }
        return target[Number(key)];
      }
      if (key === "close") return () => { if (!closed) { flush(); nodeFs.closeSync(fd); closed = true; } };
      if (key === "flush") return flush;
      if (key === "refresh") return refresh;
      const value = target[key];
      if (typeof value !== "function") return value;
      return (...args) => {
        refresh();
        const result = value.apply(target, args);
        if (mutators.has(key)) flush();
        return result;
      };
    },
    set(target, key, value) {
      target[key] = value;
      if (numeric(key) && shared && !closed) {
        const one = Uint8Array.of(target[Number(key)]);
        nodeFs.writeSync(fd, one, 0, 1, offset + Number(key));
      }
      return true;
    },
  });
  return proxy;
}
// bun:ffi is registered before this module; Bun.FFI is the same live surface.
const FFI = __builtins.get("bun:ffi");

// ---- Zstandard --------------------------------------------------------------------------------
function zstdCompressSync(input) {
  return Uint8Array.from(__zlib.zstdCompress(toU8(input)));
}
function zstdDecompressSync(input) {
  return Uint8Array.from(__zlib.zstdDecompress(toU8(input)));
}
function zstdCompress(input) {
  return Promise.resolve().then(() => zstdCompressSync(input));
}
function zstdDecompress(input) {
  return Promise.resolve().then(() => zstdDecompressSync(input));
}

// ---- TCP / UDP sockets ------------------------------------------------------------------------
function attachBunSocket(socket, handlers, data) {
  socket.data = data;
  let lastError;
  if (handlers.data) socket.on("data", chunk => handlers.data(socket, chunk));
  if (handlers.drain) socket.on("drain", () => handlers.drain(socket));
  if (handlers.timeout) socket.on("timeout", () => handlers.timeout(socket));
  if (handlers.end) socket.on("end", () => handlers.end(socket));
  socket.on("error", error => {
    lastError = error;
    if (handlers.error) handlers.error(socket, error);
  });
  if (handlers.close) socket.on("close", () => handlers.close(socket, lastError));
  return socket;
}
function bunConnect(options) {
  if (!options || typeof options !== "object") return Promise.reject(new TypeError("Bun.connect options are required"));
  const handlers = options.socket || {};
  return new Promise((resolve, reject) => {
    const socket = attachBunSocket(new nodeNet.Socket(), handlers, options.data);
    let settled = false;
    socket.once("connect", () => {
      settled = true;
      if (handlers.open) handlers.open(socket);
      resolve(socket);
    });
    socket.once("error", error => {
      if (!settled) {
        if (handlers.connectError) handlers.connectError(socket, error);
        reject(error);
      }
    });
    socket.connect({ host: options.hostname || options.host || "localhost", port: options.port });
  });
}
function bunListen(options) {
  if (!options || typeof options !== "object") throw new TypeError("Bun.listen options are required");
  const handlers = options.socket || {};
  let socketData = options.data;
  const server = nodeNet.createServer(socket => {
    attachBunSocket(socket, handlers, socketData);
    if (handlers.open) handlers.open(socket);
  });
  server.data = options.data;
  server.stop = function () { this.close(); };
  server.reload = function (next) {
    if (next && next.socket) Object.assign(handlers, next.socket);
    if (next && Object.prototype.hasOwnProperty.call(next, "data")) {
      socketData = next.data;
      server.data = next.data;
    }
    return server;
  };
  Object.defineProperty(server, "port", { enumerable: true, get() { const a = this.address(); return a && a.port; } });
  Object.defineProperty(server, "hostname", { enumerable: true, get() { const a = this.address(); return a && a.address; } });
  server.listen({ host: options.hostname || "0.0.0.0", port: options.port || 0, exclusive: !!options.exclusive });
  return server;
}
function bunUdpSocket(options = {}) {
  const handlers = options.socket || {};
  const family = options.hostname && String(options.hostname).includes(":") ? "udp6" : "udp4";
  return new Promise((resolve, reject) => {
    const socket = nodeDgram.createSocket(family);
    socket.data = options.data;
    socket.on("message", (message, rinfo) => {
      if (handlers.data) handlers.data(socket, message, rinfo.port, rinfo.address);
    });
    socket.on("error", error => {
      if (handlers.error) handlers.error(socket, error);
      reject(error);
    });
    socket.once("listening", () => {
      if (handlers.open) handlers.open(socket);
      resolve(socket);
    });
    const rawSend = socket.send.bind(socket);
    socket.send = function (data, port, address) {
      const bytes = toU8(data);
      rawSend(bytes, port, address);
      return bytes.length;
    };
    Object.defineProperty(socket, "port", { enumerable: true, get() { return this.address().port; } });
    Object.defineProperty(socket, "hostname", { enumerable: true, get() { return this.address().address; } });
    socket.bind(options.port || 0, options.hostname || "0.0.0.0");
  });
}

// ---- semver -----------------------------------------------------------------------------------
// node-semver-compatible satisfies() and order(). Supports ^ ~ x-ranges hyphen-ranges and the
// comparison operators, with the standard prerelease-tag ordering and gating.
function semverParse(v) {
  const m = /^[v=\s]*(\d+)(?:\.(\d+))?(?:\.(\d+))?(?:-([0-9A-Za-z.-]+))?(?:\+[0-9A-Za-z.-]+)?\s*$/.exec(String(v));
  if (!m) return null;
  return { major: +m[1], minor: +(m[2] || 0), patch: +(m[3] || 0), pre: m[4] ? m[4].split(".") : [] };
}
function semverCmp(a, b) {
  if (a.major !== b.major) return a.major < b.major ? -1 : 1;
  if (a.minor !== b.minor) return a.minor < b.minor ? -1 : 1;
  if (a.patch !== b.patch) return a.patch < b.patch ? -1 : 1;
  if (a.pre.length && !b.pre.length) return -1;
  if (!a.pre.length && b.pre.length) return 1;
  const n = Math.max(a.pre.length, b.pre.length);
  for (let i = 0; i < n; i++) {
    const x = a.pre[i], y = b.pre[i];
    if (x === undefined) return -1;
    if (y === undefined) return 1;
    const xn = /^\d+$/.test(x), yn = /^\d+$/.test(y);
    if (xn && yn) { if (+x !== +y) return +x < +y ? -1 : 1; }
    else if (xn) return -1;
    else if (yn) return 1;
    else if (x !== y) return x < y ? -1 : 1;
  }
  return 0;
}
function semverCoerce(str) {
  const m = /^[v=\s]*(\d+|x|X|\*)?(?:\.(\d+|x|X|\*))?(?:\.(\d+|x|X|\*))?(?:-([0-9A-Za-z.-]+))?/.exec(String(str).trim());
  const wild = (s) => s === undefined || s === "x" || s === "X" || s === "*";
  return {
    major: wild(m[1]) ? null : +m[1],
    minor: wild(m[2]) ? null : +m[2],
    patch: wild(m[3]) ? null : +m[3],
    pre: m[4] ? m[4].split(".") : [],
  };
}
const semverFill = (p) => ({ major: p.major ?? 0, minor: p.minor ?? 0, patch: p.patch ?? 0, pre: p.pre });
function semverOneComparator(tok) {
  let op = "", rest = tok;
  const opm = /^(>=|<=|>|<|=|\^|~>|~)/.exec(tok);
  if (opm) { op = opm[1]; rest = tok.slice(op.length); }
  const p = semverCoerce(rest);
  if (op === "^") {
    if (p.major === null) return [{ op: ">=", v: { major: 0, minor: 0, patch: 0, pre: [] } }];
    let hi;
    if (p.major !== 0) hi = { major: p.major + 1, minor: 0, patch: 0, pre: [] };
    else if (p.minor === null) hi = { major: 1, minor: 0, patch: 0, pre: [] };
    else if (p.minor !== 0 || p.patch === null) hi = { major: 0, minor: p.minor + 1, patch: 0, pre: [] };
    else hi = { major: 0, minor: 0, patch: p.patch + 1, pre: [] };
    return [{ op: ">=", v: semverFill(p) }, { op: "<", v: hi }];
  }
  if (op === "~" || op === "~>") {
    const hi = p.minor === null ? { major: p.major + 1, minor: 0, patch: 0, pre: [] } : { major: p.major, minor: p.minor + 1, patch: 0, pre: [] };
    return [{ op: ">=", v: semverFill(p) }, { op: "<", v: hi }];
  }
  if (op === "" || op === "=") {
    if (p.major === null) return [{ op: ">=", v: { major: 0, minor: 0, patch: 0, pre: [] } }];
    if (p.minor === null) return [{ op: ">=", v: { major: p.major, minor: 0, patch: 0, pre: [] } }, { op: "<", v: { major: p.major + 1, minor: 0, patch: 0, pre: [] } }];
    if (p.patch === null) return [{ op: ">=", v: { major: p.major, minor: p.minor, patch: 0, pre: [] } }, { op: "<", v: { major: p.major, minor: p.minor + 1, patch: 0, pre: [] } }];
    return [{ op: "=", v: semverFill(p) }];
  }
  return [{ op, v: semverFill(p) }];
}
function semverComparators(setStr) {
  setStr = String(setStr).trim();
  if (setStr === "" || setStr === "*" || setStr === "x" || setStr === "X") return [{ op: ">=", v: { major: 0, minor: 0, patch: 0, pre: [] } }];
  const hy = /^(\S+)\s+-\s+(\S+)$/.exec(setStr);
  if (hy) {
    const lo = semverCoerce(hy[1]), hi = semverCoerce(hy[2]);
    const cmps = [{ op: ">=", v: semverFill(lo) }];
    if (hi.minor === null) cmps.push({ op: "<", v: { major: hi.major + 1, minor: 0, patch: 0, pre: [] } });
    else if (hi.patch === null) cmps.push({ op: "<", v: { major: hi.major, minor: hi.minor + 1, patch: 0, pre: [] } });
    else cmps.push({ op: "<=", v: semverFill(hi) });
    return cmps;
  }
  const out = [];
  for (const tok of setStr.split(/\s+/).filter(Boolean)) out.push(...semverOneComparator(tok));
  return out.length ? out : [{ op: ">=", v: { major: 0, minor: 0, patch: 0, pre: [] } }];
}
function semverTest(ver, cmp) {
  const c = semverCmp(ver, cmp.v);
  switch (cmp.op) {
    case "=": return c === 0;
    case ">": return c > 0;
    case ">=": return c >= 0;
    case "<": return c < 0;
    case "<=": return c <= 0;
  }
  return false;
}
const semver = {
  satisfies(version, range) {
    const ver = semverParse(version);
    if (!ver) return false;
    for (const group of String(range).split("||")) {
      const cmps = semverComparators(group.trim());
      let ok = cmps.every((cmp) => semverTest(ver, cmp));
      if (ok && ver.pre.length) {
        ok = cmps.some((cmp) => cmp.v.pre.length && cmp.v.major === ver.major && cmp.v.minor === ver.minor && cmp.v.patch === ver.patch);
      }
      if (ok) return true;
    }
    return false;
  },
  order(a, b) {
    const pa = semverParse(a), pb = semverParse(b);
    if (!pa || !pb) return 0;
    return semverCmp(pa, pb);
  },
};

// ---- assemble ---------------------------------------------------------------------------------
const Bun = {
  semver,
  // identity / env
  version, revision,
  get env() { return globalThis.process.env; },
  get argv() { return globalThis.process.argv; },
  get main() { return globalThis.process.argv[1] ? nodePath.resolve(globalThis.process.argv[1]) : ""; },
  isMainThread: true,
  embeddedFiles: [],
  enableANSIColors: false,

  // timing
  nanoseconds, sleep, sleepSync,

  // strings / structural
  escapeHTML, stripANSI, stringWidth, deepEquals, deepMatch, inspect,

  // hashing
  hash, sha, CryptoHasher, MD4, MD5, SHA1, SHA224, SHA256, SHA384, SHA512, SHA512_256,

  // uuid
  randomUUIDv5, randomUUIDv7,

  // buffers / streams
  allocUnsafe, concatArrayBuffers, indexOfLine, ArrayBufferSink,
  readableStreamToArray, readableStreamToArrayBuffer, readableStreamToBytes, readableStreamToBlob,
  readableStreamToText, readableStreamToJSON, readableStreamToFormData,

  // fs / io
  file, write, stdin, stdout, stderr, Glob,

  // compression
  gzipSync, gunzipSync, deflateSync, inflateSync,

  // process / shell / net
  $, spawn, spawnSync, serve, dns,
  which, peek, fileURLToPath: (u) => nodeUrl.fileURLToPath(u), pathToFileURL: (p) => nodeUrl.pathToFileURL(p),
  resolve, resolveSync,

  // color / config formats
  color, TOML, YAML,

  // networking / global helpers
  fetch: (...a) => globalThis.fetch(...a),

  // memory / misc
  gc, shrink, unsafe,

  // runtime services
  password, secrets, CSRF, FFI,
  openInEditor,
  mmap,
  generateHeapSnapshot,
  plugin,
  build,
  Transpiler,
  FileSystemRouter: globalThis.__lumenFileSystemRouter,
  connect: bunConnect,
  listen: bunListen,
  udpSocket: bunUdpSocket,
  Cookie: globalThis.__lumenBunCookies.Cookie,
  CookieMap: globalThis.__lumenBunCookies.CookieMap,
  RedisClient: globalThis.__lumenRedisClient,
  redis: undefined,
  S3Client: globalThis.__lumenS3.S3Client,
  S3File: globalThis.__lumenS3.S3File,
  s3: undefined,
  SQL: globalThis.__lumenSQL.SQL,
  sql: undefined,
  postgres: undefined,
  zstdCompressSync,
  zstdDecompressSync,
  zstdCompress,
  zstdDecompress,
};

let defaultRedisClient;
Object.defineProperty(Bun, "redis", {
  enumerable: true, configurable: true,
  get() {
    if (!defaultRedisClient) defaultRedisClient = new Bun.RedisClient();
    return defaultRedisClient;
  },
});

let defaultS3Client;
Object.defineProperty(Bun, "s3", {
  enumerable: true, configurable: true,
  get() { if (!defaultS3Client) defaultS3Client = new Bun.S3Client(); return defaultS3Client; },
});

let defaultSqlClient;
function defaultSqlURL() {
  if (process.env.DATABASE_URL) return process.env.DATABASE_URL;
  if (process.env.MYSQL_URL) return process.env.MYSQL_URL;
  return process.env.POSTGRES_URL || process.env.PGURL || process.env.PG_URL || "postgres://localhost/postgres";
}
Object.defineProperty(Bun, "sql", {
  enumerable: true, configurable: true,
  get() { if (!defaultSqlClient) defaultSqlClient = new Bun.SQL(defaultSqlURL()); return defaultSqlClient; },
});

let defaultPostgresClient;
Object.defineProperty(Bun, "postgres", {
  enumerable: true, configurable: true,
  get() {
    if (!defaultPostgresClient) {
      const url = process.env.POSTGRES_URL || process.env.PGURL || process.env.PG_URL ||
        (/^postgres(?:ql)?:/i.test(process.env.DATABASE_URL || "") ? process.env.DATABASE_URL : "postgres://localhost/postgres");
      // Keep the default query tag and its methods while allowing a URL
      // invocation to construct a separate, independently closable client.
      defaultPostgresClient = new Proxy(new Bun.SQL(url), {
        apply(target, receiver, args) {
          if (typeof args[0] === "string" && /^postgres(?:ql)?:/i.test(args[0])) {
            return new Bun.SQL(args[0], args[1]);
          }
          return Reflect.apply(target, receiver, args);
        },
      });
    }
    return defaultPostgresClient;
  },
});

__builtins.set("bun", Bun);

// The Bun global: same object identity, non-enumerable like other host globals.
Object.defineProperty(globalThis, "Bun", { value: Bun, writable: true, enumerable: false, configurable: true });
