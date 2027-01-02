// node:fs — Node's shapes (sync, callback, and promises) over the runtime's `fs` global
// (lumen-fs) plus the `__node` filesystem ops (real stat metadata, rm, rename, copy, …).
// readFile returns a string with an encoding argument, else a Buffer.

// Node's `Stats` and, for `{ bigint: true }`, `BigIntStats`. Built from the raw fields
// `__node.stat`/`lstat`/native fstat return.
function StatsBase(raw) {
  this.dev = raw.dev; this.ino = raw.ino; this.mode = raw.mode; this.nlink = raw.nlink;
  this.uid = raw.uid; this.gid = raw.gid; this.rdev = raw.rdev; this.size = raw.size;
  this.blksize = raw.blksize; this.blocks = raw.blocks;
  this.atimeMs = raw.atimeMs; this.mtimeMs = raw.mtimeMs;
  this.ctimeMs = raw.ctimeMs; this.birthtimeMs = raw.birthtimeMs;
  this.atime = new Date(Number(raw.atimeMs)); this.mtime = new Date(Number(raw.mtimeMs));
  this.ctime = new Date(Number(raw.ctimeMs)); this.birthtime = new Date(Number(raw.birthtimeMs));
  this._kind = raw.kind;
}
defineMethods(StatsBase, class {
  isFile() { return this._kind === "file"; }
  isDirectory() { return this._kind === "dir"; }
  isSymbolicLink() { return this._kind === "symlink"; }
  isBlockDevice() { return false; }
  isCharacterDevice() { return false; }
  isFIFO() { return false; }
  isSocket() { return false; }
});
// The deprecated public constructor accepts positional fields and initializes
// the receiver, including when called by a util.inherits-style subclass.
// Internal stat results use the raw metadata path below.
function Stats(dev, mode, nlink, uid, gid, rdev, blksize, ino, size, blocks,
               atimeMs, mtimeMs, ctimeMs, birthtimeMs) {
  this.dev = dev; this.mode = mode; this.nlink = nlink;
  this.uid = uid; this.gid = gid; this.rdev = rdev; this.blksize = blksize;
  this.ino = ino; this.size = size; this.blocks = blocks;
  this.atimeMs = atimeMs; this.mtimeMs = mtimeMs;
  this.ctimeMs = ctimeMs; this.birthtimeMs = birthtimeMs;
}
defineMethods(Stats, class extends StatsBase {
  isFile() { return (this.mode & 0xf000) === 0x8000; }
  isDirectory() { return (this.mode & 0xf000) === 0x4000; }
  isSymbolicLink() { return (this.mode & 0xf000) === 0xa000; }
  isBlockDevice() { return process.platform !== "win32" && (this.mode & 0xf000) === 0x6000; }
  isCharacterDevice() { return (this.mode & 0xf000) === 0x2000; }
  isFIFO() { return process.platform !== "win32" && (this.mode & 0xf000) === 0x1000; }
  isSocket() { return process.platform !== "win32" && (this.mode & 0xf000) === 0xc000; }
});
for (const name of ["atime", "mtime", "ctime", "birthtime"]) {
  // The public constructor accepts milliseconds without coercing them yet.
  const setDate = (stat, value) => {
    Object.defineProperty(stat, name, { value, writable: true, enumerable: true, configurable: true });
    return value;
  };
  Object.defineProperty(Stats.prototype, name, {
    enumerable: true, configurable: true,
    get() { return setDate(this, new Date(Math.round(Number(this[name + "Ms"])))); },
    set(value) { setDate(this, value); },
  });
}
class BigIntStats extends StatsBase {
  constructor(raw) {
    super(raw);
    this.atimeNs = raw.atimeNs; this.mtimeNs = raw.mtimeNs;
    this.ctimeNs = raw.ctimeNs; this.birthtimeNs = raw.birthtimeNs;
  }
}

function makeStats(raw, bigint = false) {
  if (bigint) return new BigIntStats(raw);
  const stat = Object.create(Stats.prototype);
  StatsBase.call(stat, raw);
  return stat;
}

// Node stores the numeric UV_DIRENT_* type under a symbol, not a string key.
const kDirentType = Symbol("type");
const direntTypes = {
  other: 0, file: 1, dir: 2, symlink: 3, fifo: 4, socket: 5, char: 6, block: 7,
};

class Dirent {
  constructor(name, type, parentPath) {
    this.name = name;
    this.parentPath = parentPath;
    this[kDirentType] = type;
  }
  isFile() { return this[kDirentType] === direntTypes.file; }
  isDirectory() { return this[kDirentType] === direntTypes.dir; }
  isSymbolicLink() { return this[kDirentType] === direntTypes.symlink; }
  isBlockDevice() { return this[kDirentType] === direntTypes.block; }
  isCharacterDevice() { return this[kDirentType] === direntTypes.char; }
  isFIFO() { return this[kDirentType] === direntTypes.fifo; }
  isSocket() { return this[kDirentType] === direntTypes.socket; }
}

function makeDirent(name, kind, parentPath) {
  return new Dirent(name, direntTypes[kind], parentPath);
}

const encOf = (options) => (typeof options === "string" ? options : options && options.encoding);

// A function that puts a path into the encoding asked for: text by default, or a Buffer. It is
// made before the operation, so that a bad encoding has no effect on the disk.
function pathEncoder(options) {
  if (typeof options === "string") options = { encoding: options };
  if (options != null && typeof options !== "object" && typeof options !== "function") {
    throw Object.assign(
      new TypeError('The "options" argument must be of type string or an instance of Object'),
      { code: "ERR_INVALID_ARG_TYPE" }
    );
  }
  const encoding = options?.encoding;
  if (encoding && encoding !== "buffer" && !Buffer.isEncoding(encoding)) {
    throw Object.assign(
      new TypeError(`The argument 'encoding' is invalid encoding. Received '${String(encoding)}'`),
      { code: "ERR_INVALID_ARG_VALUE" }
    );
  }
  return (path) => {
    if (!encoding && typeof path === "string") return path;
    const bytes = Buffer.from(path);
    return encoding === "buffer" ? bytes : bytes.toString(encoding || "utf8");
  };
}

// The mode of a file or directory to create, which may be an octal string. A bad one must
// throw: ignoring it would create the file with the default, wider permissions.
function parseMode(mode) {
  if (mode === undefined || mode === null) return undefined;
  return parseRequiredMode(mode);
}

// chmod has no default mode, so a missing one throws too.
function parseRequiredMode(mode) {
  if (typeof mode === "string") {
    if (!/^[0-7]+$/.test(mode)) {
      throw Object.assign(
        new TypeError(`The argument 'mode' must be a 32-bit unsigned integer or an octal string. Received '${mode}'`),
        { code: "ERR_INVALID_ARG_VALUE" }
      );
    }
    mode = parseInt(mode, 8);
  }
  if (typeof mode !== "number") {
    throw Object.assign(new TypeError('The "mode" argument must be of type number'), { code: "ERR_INVALID_ARG_TYPE" });
  }
  if (!Number.isInteger(mode)) throw outOfRange("mode", "an integer", mode);
  if (mode < 0 || mode > 0xffffffff) throw outOfRange("mode", ">= 0 && <= 4294967295", mode);
  return mode;
}

// The COPYFILE_* flags of a copy. A bad value must throw: ignoring it would drop
// COPYFILE_EXCL and overwrite the destination.
function parseCopyMode(mode) {
  if (mode === undefined || mode === null) return 0;
  if (typeof mode !== "number") {
    throw Object.assign(new TypeError('The "mode" argument must be of type number'), { code: "ERR_INVALID_ARG_TYPE" });
  }
  // copyFile truncates fractions, so -0.5 and 7.5 are valid.
  if (!(mode > -1 && mode < 8)) throw outOfRange("mode", ">= 0 && <= 7", mode);
  return mode | 0;
}

// Default only an omitted length to zero: coercing bad input can erase a file.
function truncateLength(len = 0) {
  if (typeof len !== "number") {
    throw Object.assign(new TypeError('The "len" argument must be of type number'), { code: "ERR_INVALID_ARG_TYPE" });
  }
  if (!Number.isInteger(len)) throw outOfRange("len", "an integer", len);
  if (!Number.isSafeInteger(len)) throw outOfRange("len", ">= -9007199254740991 && <= 9007199254740991", len);
  return Math.max(0, len);
}

function outOfRange(name, requirement, received) {
  const err = new RangeError(
    `The value of "${name}" is out of range. It must be ${requirement}. Received ${received}`
  );
  err.code = "ERR_OUT_OF_RANGE";
  return err;
}

function assertBufferView(buffer) {
  if (!ArrayBuffer.isView(buffer)) {
    throw Object.assign(
      new TypeError('The "buffer" argument must be an instance of Buffer, TypedArray, or DataView'),
      { code: "ERR_INVALID_ARG_TYPE" }
    );
  }
}

function resolveReadParams(buffer, offset, length, position) {
  assertBufferView(buffer);
  if (offset != null && typeof offset === "object") {
    const o = offset;
    const off = o.offset == null ? 0 : o.offset;
    const len = o.length == null ? buffer.byteLength - off : o.length;
    const pos = o.position == null ? null : o.position;
    return [off, len, pos];
  }
  const off = offset == null ? 0 : offset;
  const len = length == null ? buffer.byteLength - off : length;
  const pos = position == null ? null : position;
  return [off, len, pos];
}

function validateReadBounds(buffer, offset, length) {
  assertBufferView(buffer);
  if (typeof offset !== "number" || !Number.isInteger(offset)) {
    throw outOfRange("offset", "an integer", offset);
  }
  if (offset < 0 || offset > buffer.byteLength) {
    throw outOfRange("offset", `>= 0 && <= ${buffer.byteLength}`, offset);
  }
  if (
    typeof length !== "number" ||
    Number.isNaN(length) ||
    length < 0 ||
    length > buffer.byteLength - offset
  ) {
    throw outOfRange("length", `>= 0 && <= ${buffer.byteLength - offset}`, length);
  }
}

// Node's fs accepts a path string, a Buffer, or a file: URL (string or URL object). Reduce any
// of those to a filesystem path.
function openPath(p) {
  if (!(p instanceof Uint8Array) || process.platform === "win32") return toPath(p);
  if (p.includes(0)) throw nullBytesInPath();
  return p;
}

function toPath(p) {
  let s = p;
  if (p instanceof Uint8Array) {
    s = Buffer.from(p).toString("utf8");
  } else if (typeof p !== "string" && !(p instanceof URL)) {
    throw Object.assign(
      new TypeError('The "path" argument must be of type string or an instance of Buffer or URL'),
      { code: "ERR_INVALID_ARG_TYPE" }
    );
  }
  if (p instanceof URL || s.startsWith("file://")) s = __builtins.get("url").fileURLToPath(s);
  if (s.includes("\0")) throw nullBytesInPath();
  return s;
}

function nullBytesInPath() {
  return Object.assign(
    new TypeError('The argument "path" must be a string, Uint8Array, or URL without null bytes'),
    { code: "ERR_INVALID_ARG_VALUE" }
  );
}

function assertCallback(cb) {
  if (typeof cb !== "function") {
    throw Object.assign(new TypeError('The "cb" argument must be of type function'), { code: "ERR_INVALID_ARG_TYPE" });
  }
}

// Coerce write data (string | Buffer | TypedArray | DataView | ArrayBuffer) to a Buffer for the
// byte ops. Buffer.from copies views/ArrayBuffers, so the returned Buffer owns its bytes.
function toBuffer(data, encoding) {
  if (typeof data === "string") return Buffer.from(data, encoding || "utf8");
  return Buffer.from(data);
}

// A synthesized errno-tagged Error, matching the shape `__node`'s ops produce.
function fsError(code, syscall, path, extra) {
  const msg = `${code}: ${extra || "operation failed"}, ${syscall}${path != null ? ` '${path}'` : ""}`;
  const err = new Error(msg);
  err.code = code;
  err.syscall = syscall;
  if (path != null) err.path = path;
  return err;
}

// Preserve exclusive creation through to the native open operation.
function flagToMode(flags) {
  if (flags == null) return "r";
  if (typeof flags === "number") {
    const c = nodeFs.constants;
    const rw = flags & 3; // O_RDONLY=0, O_WRONLY=1, O_RDWR=2
    if ((flags & c.O_CREAT) && (flags & c.O_EXCL)) {
      if (rw === 0) return "rx";
      const mode = flags & c.O_APPEND ? "ax" : "wx";
      return rw === 1 ? mode : mode + "+";
    }
    if (flags & c.O_APPEND) return rw === 0 ? "a" : "a+";
    if (flags & c.O_TRUNC || flags & c.O_CREAT) return rw === 2 ? "w+" : "w";
    if (rw === 2) return "r+";
    return "r";
  }
  switch (String(flags)) {
    case "r": case "rs": return "r";
    case "r+": case "rs+": return "r+";
    case "w": return "w";
    case "wx": case "xw": return "wx";
    case "w+": return "w+";
    case "wx+": case "xw+": return "wx+";
    case "a": return "a";
    case "ax": case "xa": return "ax";
    case "a+": return "a+";
    case "ax+": case "xa+": return "ax+";
    default: return "r";
  }
}

// Resolve the options at call time. A callback may only receive errors from the operation
// itself, not argument validation errors, and the caller can mutate its options afterwards.
function symlinkArgs(target, path, type) {
  if (type !== undefined && type !== null && !["dir", "file", "junction"].includes(type)) {
    throw Object.assign(new TypeError(
      `The argument 'type' must be one of: 'dir', 'file', 'junction', null, undefined. Received ${__builtins.get("util").inspect(type)}`
    ), { code: "ERR_INVALID_ARG_VALUE" });
  }
  target = toPath(target);
  path = toPath(path);
  if (process.platform === "win32") {
    // A junction holds a full path. Other links hold the target as given, but Windows does not
    // follow one with forward slashes.
    target = type === "junction" ? pathMod().resolve(path, "..", target) : target.replaceAll("/", "\\");
  }
  return [target, path, type];
}
function mkdirArgs(path, options) {
  const isMode = typeof options === "number" || typeof options === "string";
  const mode = parseMode(isMode ? options : options?.mode);
  return [toPath(path), !!options?.recursive, mode];
}

function validateReadFileBuffer(buffer) {
  if (buffer !== undefined && typeof buffer !== "function" && !ArrayBuffer.isView(buffer)) {
    throw Object.assign(new TypeError("options.buffer must be a view or allocator function"), {
      code: "ERR_INVALID_ARG_TYPE",
    });
  }
}

// Read into the caller's view without allocating the entire file a second time.
function fileReadView(stat, options) {
  const size = stat.isFile() ? stat.size : 0;
  const allocate = typeof options.buffer === "function";
  const view = allocate ? options.buffer(size) : options.buffer;
  const field = allocate ? "options.buffer()" : "options.buffer";
  if (!ArrayBuffer.isView(view)) {
    throw Object.assign(new TypeError(field + " must be a Buffer, TypedArray or DataView"), {
      code: "ERR_INVALID_ARG_TYPE",
    });
  }
  const buffer = new Buffer(view.buffer, view.byteOffset, view.byteLength);
  const tooSmall = () => Object.assign(new TypeError(field + ".byteLength is too small for the file"), {
    code: "ERR_INVALID_ARG_VALUE",
  });
  if (size > buffer.length) throw tooSmall();
  const limit = size || buffer.length;
  return { buffer, limit, size, tooSmall };
}
function fileReadResult(buffer, pos, options) {
  const result = new Buffer(buffer.buffer, buffer.byteOffset, pos);
  return options.encoding ? result.toString(options.encoding) : result;
}

function readFileInto(fd, options) {
  const stat = nodeFs.fstatSync(fd);
  const { buffer, limit, size, tooSmall } = fileReadView(stat, options);
  let pos = 0;
  while (pos < limit) {
    const n = nodeFs.readSync(fd, buffer, pos, Math.min(65536, limit - pos), null);
    if (n === 0) break;
    pos += n;
  }
  // Pipes and virtual files can report size zero. Only probe if the view filled up.
  if (!size && pos === limit && nodeFs.readSync(fd, Buffer.alloc(1), 0, 1, null)) throw tooSmall();
  return fileReadResult(buffer, pos, options);
}

async function readFileIntoAsync(fd, options) {
  const stat = await asyncStat("fstat", fd);
  const { buffer, limit, size, tooSmall } = fileReadView(stat, options);
  let pos = 0;
  while (pos < limit) {
    const n = await readAsync(fd, buffer, pos, Math.min(65536, limit - pos), null);
    if (n === 0) break;
    pos += n;
  }
  // Pipes and virtual files can report size zero. Only probe if the view filled up.
  if (!size && pos === limit && await readAsync(fd, Buffer.alloc(1), 0, 1, null)) throw tooSmall();
  return fileReadResult(buffer, pos, options);
}

// Keep one mutable binding so libraries can intercept path reads.
const fsBinding = {
  FSReqCallback: class FSReqCallback {},
  kUsePromises: Symbol("kUsePromises"),
  readFileUtf8(path) { return Buffer.from(__node.readBytes(toPath(path))).toString("utf8"); },
  open(path, flags, mode, req) {
    if (!req) return nodeFs.openSync(path, flags, mode);
    openAsync(path, flags, mode).then(fd => req.oncomplete(null, fd), error => req.oncomplete(error));
  },
};

const defaultFsOpen = fsBinding.open;
const defaultReadFileUtf8 = fsBinding.readFileUtf8;

class ReadFileContext {
  constructor(callback, encoding) {
    this.callback = callback;
    this.encoding = encoding;
    this.size = this.pos = 0;
    this.buffers = [];
  }
  read() {
    readFileAsync(this.fd, this.encoding).then(result => {
      this.result = result;
      this.close();
    }, error => this.close(error));
  }
  close(error) {
    nodeFs.close(this.fd, closeError => this.callback(error || closeError || null, this.result));
  }
}

function checkStdin(fd, len) {
  // The stream pump owns the blocking stdin lock until its read completes.
  if (fd === 0 && len > 0 && process.stdin?._readableState?.reading) {
    const error = new Error("EAGAIN: resource temporarily unavailable, read");
    error.code = "EAGAIN";
    error.syscall = "read";
    throw error;
  }
}

const nodeFs = {
  readFileSync(path, options) {
    if (options && options.buffer !== undefined) {
      validateReadFileBuffer(options.buffer);
      if (typeof path === "number") return readFileInto(path, options);
      const fd = nodeFs.openSync(path, options.flag || "r");
      try { return readFileInto(fd, options); } finally { nodeFs.closeSync(fd); }
    }
    // Route byte paths through openSync so they reach the OS without UTF-8 decoding.
    if (path instanceof Uint8Array && process.platform !== "win32") {
      const fd = nodeFs.openSync(path, options?.flag || "r");
      try { return nodeFs.readFileSync(fd, options); } finally { nodeFs.closeSync(fd); }
    }
    // A numeric fd reads via the handle; a path reads the file.
    if (typeof path === "number") {
      const bytes = nodeFs.readvBytes(path);
      const enc = encOf(options);
      return enc ? bytes.toString(enc) : bytes;
    }
    const enc = encOf(options);
    if (enc === "utf8" || enc === "utf-8") return fsBinding.readFileUtf8(toPath(path), 0);
    const bytes = Buffer.from(__node.readBytes(toPath(path)));
    return enc ? bytes.toString(enc) : bytes;
  },
  writeFileSync(path, data, options) {
    const enc = encOf(options);
    const buf = toBuffer(data, enc);
    if (typeof path === "number") { nodeFs.writeSync(path, buf, 0, undefined, null); return; }
    // Write raw bytes via a handle so binary content is preserved (the string op re-encodes UTF-8).
    const flag = (options && options.flag) || "w";
    const fd = __fs_native.openSync(openPath(path), flagToMode(flag), parseMode(options?.mode));
    try { __fs_native.pwriteSync(fd, buf, -1); } finally { __fs_native.closeSync(fd); }
  },
  appendFileSync(path, data, options) {
    const enc = encOf(options);
    const buf = toBuffer(data, enc);
    if (typeof path === "number") { nodeFs.writeSync(path, buf); return; }
    const fd = __fs_native.openSync(openPath(path), "a", parseMode(options?.mode));
    try { __fs_native.pwriteSync(fd, buf, -1); } finally { __fs_native.closeSync(fd); }
  },
  existsSync(path) {
    try { return __fs_native.existsSync(toPath(path)); } catch { return false; }
  },
  mkdirSync(path, options) {
    return __node.mkdir(...mkdirArgs(path, options));
  },
  rmdirSync(path, options) {
    __node.rm(toPath(path), !!(options && options.recursive), false, true);
  },
  rmSync(path, options) {
    __node.rm(toPath(path), !!(options && options.recursive), !!(options && options.force));
  },
  readdirSync(path, options) {
    const p = toPath(path);
    if (options && options.withFileTypes) {
      return __node.readdirTypes(p, true).map(([name, kind]) => makeDirent(name, kind, p));
    }
    const names = __fs_native.readdirSync(p);
    return encOf(options) === "buffer" ? names.map((n) => Buffer.from(n, "utf8")) : names;
  },
  unlinkSync(path) {
    __fs_native.unlinkSync(toPath(path));
  },
  renameSync(from, to) {
    __node.rename(toPath(from), toPath(to));
  },
  copyFileSync(from, to, mode) {
    __node.copyFile(openPath(from), openPath(to), parseCopyMode(mode));
  },
  linkSync(existing, path) {
    __node.link(toPath(existing), toPath(path));
  },
  statSync(path, options = undefined) {
    const bigint = !!options?.bigint;
    const raw = __node.stat(toPath(path), options?.throwIfNoEntry === false, bigint);
    return raw === undefined ? undefined : makeStats(raw, bigint);
  },
  lstatSync(path, options = undefined) {
    const bigint = !!options?.bigint;
    const raw = __node.lstat(toPath(path), options?.throwIfNoEntry === false, bigint);
    return raw === undefined ? undefined : makeStats(raw, bigint);
  },
  readlinkSync(path, options) {
    const encode = pathEncoder(options);
    return encode(__node.readlink(toPath(path)));
  },
  symlinkSync(target, path, type) {
    __node.symlink(...symlinkArgs(target, path, type));
  },
  accessSync(path, mode) {
    __node.access(toPath(path));
  },
  chmodSync(path, mode) {
    __node.chmod(toPath(path), parseRequiredMode(mode));
  },
  utimesSync(path, atime, mtime) {
    __node.utimes(toPath(path), toUnixSeconds(atime), toUnixSeconds(mtime));
  },
  lutimesSync(path, atime, mtime) {
    __node.lutimes(toPath(path), toUnixSeconds(atime), toUnixSeconds(mtime));
  },
  mkdtempSync(prefix, options) {
    const encode = pathEncoder(options);
    return encode(__node.mkdtemp(toPath(prefix)));
  },
  mkdtempDisposableSync(prefix, options) {
    const encode = pathEncoder(options);
    const dir = nodeFs.mkdtempSync(prefix);
    // Capture the absolute path before callers can change cwd or mutate a Buffer.
    const fullPath = __builtins.get("path").isAbsolute(dir) ? dir : process.cwd() + "/" + dir;
    const remove = () => nodeFs.rmSync(fullPath, { recursive: true });
    return { path: encode(dir), remove, [Symbol.dispose]: remove };
  },
  realpathSync(path, options) {
    const encode = pathEncoder(options);
    return encode(__node.realpathBytes(toPath(path)));
  },
  statfsSync(path) {
    return __node.statfs(toPath(path));
  },

  // ---- file-descriptor ops ----
  openSync(path, flags, mode) {
    return __fs_native.openSync(openPath(path), flagToMode(flags), parseMode(mode));
  },
  closeSync(fd) {
    __fs_native.closeSync(fd);
  },
  fstatSync(fd, options = undefined) {
    const bigint = !!options?.bigint;
    return makeStats(__fs_native.fstatSync(fd, bigint), bigint);
  },
  ftruncateSync(fd, len) {
    __fs_native.ftruncateSync(fd, truncateLength(len));
  },
  truncateSync(path, len) {
    if (typeof path === "number") return nodeFs.ftruncateSync(path, len);
    const fd = nodeFs.openSync(path, "r+");
    try { nodeFs.ftruncateSync(fd, len); } finally { nodeFs.closeSync(fd); }
  },
  fsyncSync(fd) { __fs_native.fsyncSync(fd); },
  fdatasyncSync(fd) { __fs_native.fdatasyncSync(fd); },
  fchmodSync(fd, mode) { __fs_native.fchmodSync(fd, parseRequiredMode(mode)); },
  futimesSync(fd, atime, mtime) {
    __fs_native.futimesSync(fd, toUnixSeconds(atime), toUnixSeconds(mtime));
  },
  // Read through EOF from the descriptor's current position without closing it.
  readvBytes(fd) {
    const chunks = [];
    let total = 0;
    while (true) {
      const bytes = __fs_native.preadSync(fd, 65536, -1);
      if (bytes.length === 0) break;
      chunks.push(Buffer.from(bytes));
      total += bytes.length;
    }
    return Buffer.concat(chunks, total);
  },
  readSync(fd, buffer, offset, length, position) {
    const [off, len, pos] = resolveReadParams(buffer, offset, length, position);
    validateReadBounds(buffer, off, len);
    checkStdin(fd, len);
    const bytes = __fs_native.preadSync(fd, len, pos == null ? -1 : pos);
    new Uint8Array(buffer.buffer, buffer.byteOffset, buffer.byteLength).set(bytes, off);
    return bytes.length;
  },
  writeSync(fd, data, a, b, c) {
    if (typeof data === "string") {
      const position = a == null ? -1 : a;
      const bytes = Buffer.from(data, b || "utf8");
      return __fs_native.pwriteSync(fd, bytes, position);
    }
    const buf = toBuffer(data);
    let offset = a || 0;
    let length = b == null ? buf.length - offset : b;
    const position = c == null ? -1 : c;
    const slice = buf.subarray(offset, offset + length);
    return __fs_native.pwriteSync(fd, slice, position);
  },
  readvSync(fd, buffers, position) {
    let total = 0;
    let pos = position == null ? -1 : position;
    for (const buf of buffers) {
      const bytes = __fs_native.preadSync(fd, buf.length, pos);
      if (bytes.length === 0) break;
      buf.set(bytes, 0);
      total += bytes.length;
      if (pos >= 0) pos += bytes.length;
    }
    return total;
  },
  writevSync(fd, buffers, position) {
    let total = 0;
    let pos = position == null ? -1 : position;
    for (const buf of buffers) {
      const n = __fs_native.pwriteSync(fd, buf, pos);
      total += n;
      if (pos >= 0) pos += n;
    }
    return total;
  },

  chownSync(path, uid, gid) { __node.chown(toPath(path), Number(uid), Number(gid)); },
  lchownSync(path, uid, gid) { __node.lchown(toPath(path), Number(uid), Number(gid)); },
  fchownSync(fd, uid, gid) { __fs_native.fchownSync(fd, Number(uid), Number(gid)); },
  lchmodSync(path, mode) { __node.lchmod(toPath(path), parseRequiredMode(mode)); },
};
nodeFs.realpathSync.native = nodeFs.realpathSync;

// _toUnixTimestamp: seconds since epoch, from a number|string|Date (Node's internal helper).
function toUnixSeconds(time) {
  if (time == null) return Date.now() / 1000;
  if (time instanceof Date) return time.getTime() / 1000;
  if (typeof time === "number") return time > 1e11 ? time / 1000 : time;
  const n = Number(time);
  if (!Number.isNaN(n)) return n;
  return new Date(time).getTime() / 1000;
}
nodeFs._toUnixTimestamp = toUnixSeconds;

// Native completions use Node's (error, value) convention. Keep all argument
// coercion, Buffer views and JS result objects on the originating realm.
function fsRequest(native, op, ...args) {
  return new Promise((resolve, reject) => {
    native((error, value) => error ? reject(error) : resolve(value), op, ...args);
  });
}
const fileOp = (op, ...args) => fsRequest(__node.fileAsync, op, ...args);
const pathOp = (op, ...args) => fsRequest(__node.pathAsync, op, ...args);

async function openAsync(path, flags, mode) {
  return fileOp("open", openPath(path), flagToMode(flags), parseMode(mode));
}
async function withFile(path, flags, mode, fn) {
  if (path instanceof FileHandle) path = path.fd;
  if (typeof path === "number") return fn(path);
  const fd = await openAsync(path, flags, mode);
  try { return await fn(fd); }
  finally { await fileOp("close", fd); }
}
async function readAsync(fd, buffer, offset, length, position) {
  const [off, len, pos] = resolveReadParams(buffer, offset, length, position);
  validateReadBounds(buffer, off, len);
  checkStdin(fd, len);
  const bytes = await fileOp("read", fd, len, pos ?? -1);
  new Uint8Array(buffer.buffer, buffer.byteOffset, buffer.byteLength).set(bytes, off);
  return bytes.length;
}
async function writeAsync(fd, data, a, b, c) {
  if (typeof data === "string") return fileOp("write", fd, Buffer.from(data, b || "utf8"), a ?? -1);
  const buf = toBuffer(data);
  const offset = a || 0;
  return fileOp("write", fd, buf.subarray(offset, offset + (b ?? buf.length - offset)), c ?? -1);
}
async function vectorAsync(write, fd, buffers, position) {
  let total = 0;
  let pos = position ?? -1;
  for (const buf of buffers) {
    const n = write ? await fileOp("write", fd, buf, pos) : await readAsync(fd, buf, 0, buf.byteLength, pos);
    total += n;
    if (pos >= 0) pos += n;
    if (!write && n < buf.byteLength) break;
  }
  return total;
}
async function writeFileAsync(path, data, options, append) {
  const bytes = toBuffer(data, encOf(options));
  if (path instanceof FileHandle) path = path.fd;
  if (typeof path === "number") {
    await fileOp("write", path, bytes, -1);
    return;
  }
  const flags = append ? "a" : flagToMode(options?.flag || "w");
  await fileOp("writeFile", openPath(path), flags, parseMode(options?.mode), bytes);
}
async function asyncStat(op, path, options) {
  const bigint = !!options?.bigint;
  const raw = op === "fstat" ? await fileOp(op, path, bigint)
    : await pathOp(op, toPath(path), options?.throwIfNoEntry === false, bigint);
  return raw === undefined ? undefined : makeStats(raw, bigint);
}
async function readdirAsync(path, options) {
  const p = toPath(path);
  const entries = await pathOp("scandir", p, true);
  if (options?.withFileTypes) return entries.map(([name, kind]) => makeDirent(name, kind, p));
  const binary = encOf(options) === "buffer";
  return entries.map(([name]) => binary ? Buffer.from(name, "utf8") : name);
}

// Invoke user callbacks outside promise reactions so thrown errors reach the
// uncaught-exception handler and can never trigger a second callback.
function deliverFs(promise, cb, ...extra) {
  promise.then(value => process.nextTick(() => cb(null, value, ...extra)),
               error => process.nextTick(() => cb(error)));
}
function callbackify(fn) {
  return function (...args) {
    const cb = args.pop();
    assertCallback(cb);
    let promise;
    try { promise = fn(...args); }
    catch (error) { process.nextTick(() => cb(error)); return; }
    deliverFs(promise, cb);
  };
}

const readFileCallback = callbackify(readFileAsync);
nodeFs.readFile = function (...args) {
  // Like Node, reject a bad path before returning, whichever read path is taken below.
  if (typeof args[0] !== "number" && typeof args[args.length - 1] === "function") toPath(args[0]);
  // Ordinary Buffer reads can use the native callback directly.
  if (fsBinding.open === defaultFsOpen && typeof args[0] === "string" &&
      !args[0].startsWith("file://")) {
    if (args.length === 2 && typeof args[1] === "function") {
      return __node.readBytesAsync(args[0], args[1], Buffer.prototype);
    }
    if (args.length === 3 && args[1] == null && typeof args[2] === "function") {
      return __node.readBytesAsync(args[0], args[2], Buffer.prototype);
    }
  }
  // Node rejects a malformed buffer immediately, not via the eventual callback.
  if (typeof args[1] !== "function") validateReadFileBuffer(args[1]?.buffer);
  const [path, options] = args;
  if (fsBinding.open === defaultFsOpen || typeof path === "number" || options?.buffer !== undefined) return readFileCallback(...args);
  const callback = args[args.length - 1];
  assertCallback(callback);
  const req = new fsBinding.FSReqCallback();
  req.context = new ReadFileContext(callback, encOf(options));
  req.oncomplete = function (error, fd) {
    if (error) return callback(error);
    this.context.fd = fd;
    this.context.read();
  };
  fsBinding.open(path, 0, 0o666, req);
};
for (const name of ["writeFile", "appendFile", "rmdir", "rm", "readdir", "unlink", "rename",
                    "link", "stat", "lstat", "statfs", "symlink", "access", "chown",
                    "lchown", "utimes", "lutimes", "opendir"]) {
  nodeFs[name] = callbackify((...args) => fsPromises[name](...args));
}
// A bad encoding throws here and does not reach the callback.
for (const name of ["readlink", "mkdtemp", "realpath"]) {
  nodeFs[name] = function (path, options, cb) {
    if (typeof options === "function") { cb = options; options = undefined; }
    assertCallback(cb);
    const encode = pathEncoder(options);
    // Read bytes before encoding; default promise text would discard non-UTF-8 bytes.
    deliverFs(fsPromises[name](path, name === "mkdtemp" ? undefined : "buffer").then(encode), cb);
  };
}
nodeFs.realpath.native = nodeFs.realpath;
// These overloads validate before returning, including when the I/O will fail.
nodeFs.symlink = function (target, path, type, cb) {
  if (typeof type === "function") { cb = type; type = undefined; }
  const args = symlinkArgs(target, path, type);
  assertCallback(cb);
  deliverFs(pathOp("symlink", ...args), cb);
};
nodeFs.mkdir = function (path, options, cb) {
  if (typeof options === "function") { cb = options; options = undefined; }
  const args = mkdirArgs(path, options);
  assertCallback(cb);
  deliverFs(pathOp("mkdir", ...args), cb);
};
nodeFs.copyFile = function (from, to, mode, cb) {
  if (typeof mode === "function") { cb = mode; mode = undefined; }
  const args = [openPath(from), openPath(to), parseCopyMode(mode)];
  assertCallback(cb);
  deliverFs(pathOp("copyfile", ...args), cb);
};
nodeFs.chmod = (path, mode, cb) => {
  const args = [toPath(path), parseRequiredMode(mode)];
  assertCallback(cb);
  deliverFs(pathOp("chmod", ...args), cb);
};
nodeFs.fchmod = (fd, mode, cb) => {
  const bits = parseRequiredMode(mode);
  assertCallback(cb);
  deliverFs(fileOp("fchmod", fd, bits), cb);
};
nodeFs.lchmod = (path, mode, cb) => {
  assertCallback(cb);
  const bits = parseRequiredMode(mode);
  deliverFs(pathOp("lchmod", toPath(path), bits), cb);
};
nodeFs.fchown = callbackify((fd, uid, gid) => fileOp("fchown", fd, Number(uid), Number(gid)));
nodeFs.futimes = callbackify((fd, a, m) => fileOp("futimes", fd, toUnixSeconds(a), toUnixSeconds(m)));
nodeFs.fstat = callbackify((fd, options) => asyncStat("fstat", fd, options));
// Callback forms must reject invalid lengths synchronously, before any I/O.
function truncateCallback(operation) {
  return function (target, len, cb) {
    if (typeof len === "function") { cb = len; len = undefined; }
    const size = truncateLength(len);
    assertCallback(cb);
    deliverFs(operation(target, size), cb);
  };
}
nodeFs.truncate = truncateCallback((path, len) => fsPromises.truncate(path, len));
nodeFs.ftruncate = truncateCallback((fd, len) => fileOp("ftruncate", fd, len));
nodeFs.fsync = callbackify(fd => fileOp("fsync", fd));
nodeFs.fdatasync = callbackify(fd => fileOp("fdatasync", fd));
nodeFs.close = (fd, cb = (error) => { if (error) throw error; }) => {
  assertCallback(cb);
  deliverFs(fileOp("close", fd), cb);
};
nodeFs.open = callbackify(openAsync);
nodeFs.exists = function (path, cb) {
  assertCallback(cb);
  fsPromises.access(path).then(() => process.nextTick(() => cb(true)), () => process.nextTick(() => cb(false)));
};

// read(fd, buffer, offset, length, position, cb) | read(fd, options, cb) | read(fd, cb).
// Callback receives (err, bytesRead, buffer) — Node's non-standard 3-arg convention.
nodeFs.read = function (fd, a, b, c, d, e) {
  let buffer, offset, length, position, cb;
  if (typeof a === "function") {
    cb = a; buffer = Buffer.alloc(16384); offset = 0; length = buffer.byteLength; position = null;
  } else if (a != null && typeof a === "object" && !ArrayBuffer.isView(a)) {
    buffer = a.buffer || Buffer.alloc(16384);
    [offset, length, position] = resolveReadParams(buffer, a);
    cb = b;
  } else if (typeof b === "function") {
    buffer = a;
    [offset, length, position] = resolveReadParams(buffer);
    cb = b;
  } else {
    buffer = a;
    [offset, length, position] = resolveReadParams(buffer, b, c, d);
    cb = (b != null && typeof b === "object") ? c : e;
  }
  validateReadBounds(buffer, offset, length);
  assertCallback(cb);
  deliverFs(readAsync(fd, buffer, offset, length, position), cb, buffer);
};

// write(fd, buffer, offset, length, position, cb) | write(fd, string, position, encoding, cb).
// Callback receives (err, bytesWritten, buffer|string).
nodeFs.write = function (fd, data, ...rest) {
  const cb = rest.pop();
  assertCallback(cb);
  deliverFs(writeAsync(fd, data, rest[0], rest[1], rest[2]), cb, data);
};

nodeFs.readv = function (fd, buffers, position, cb) {
  if (typeof position === "function") { cb = position; position = null; }
  assertCallback(cb);
  deliverFs(vectorAsync(false, fd, buffers, position), cb, buffers);
};
nodeFs.writev = function (fd, buffers, position, cb) {
  if (typeof position === "function") { cb = position; position = null; }
  assertCallback(cb);
  deliverFs(vectorAsync(true, fd, buffers, position), cb, buffers);
};

// ---- cp / cpSync (recursive copy) ----
const pathMod = () => __builtins.get("path");

function cpOptions(options) {
  if (options !== undefined && (options === null || typeof options !== "object" || Array.isArray(options))) {
    throw Object.assign(new TypeError('The "options" argument must be of type object'), {
      code: "ERR_INVALID_ARG_TYPE",
    });
  }
  // Omitted options take Node's defaults; an explicitly undefined boolean
  // option is invalid. Snapshot own enumerable properties before validating
  // or calling a filter, including getters that may mutate the input.
  const result = {
    dereference: false, errorOnExist: false, force: true,
    preserveTimestamps: false, recursive: false, verbatimSymlinks: false,
    ...options,
  };
  for (const key of ["dereference", "errorOnExist", "force", "preserveTimestamps",
                     "recursive", "verbatimSymlinks"]) {
    if (typeof result[key] !== "boolean") {
      throw Object.assign(new TypeError(`The "options.${key}" property must be of type boolean`), {
        code: "ERR_INVALID_ARG_TYPE",
      });
    }
  }
  if (result.filter !== undefined && typeof result.filter !== "function") {
    throw Object.assign(new TypeError('The "options.filter" property must be of type function'), {
      code: "ERR_INVALID_ARG_TYPE",
    });
  }
  // Validate before unlinking an existing destination. copyFile flags accept
  // null/undefined as mode zero, but cp never accepts a fractional bitmask.
  const mode = result.mode ?? 0;
  if (typeof mode !== "number") {
    throw Object.assign(new TypeError('The "mode" argument must be of type number'), {
      code: "ERR_INVALID_ARG_TYPE",
    });
  }
  if (!Number.isInteger(mode)) throw outOfRange("mode", "an integer", mode);
  if (mode < 0 || mode > 7) throw outOfRange("mode", ">= 0 && <= 7", mode);
  if (result.dereference && result.verbatimSymlinks) {
    throw Object.assign(new TypeError(
      'Option "dereference" cannot be used in combination with option "verbatimSymlinks"'
    ), { code: "ERR_INCOMPATIBLE_OPTION_PAIR" });
  }
  result.mode = mode;
  return result;
}

function cpError(asyncCopy, code, errno, path, message) {
  // Node constructs these errors in different layers for synchronous and async
  // copies; only EEXIST exposes the system-error fields in both.
  if (asyncCopy || code === "ERR_FS_CP_EEXIST") {
    return Object.assign(fsError(code, "cp", path, message), { errno });
  }
  return Object.assign(new Error(message), { code });
}

const optionalCpStat = { bigint: true, throwIfNoEntry: false };
const sameCpEntry = (a, b) => a !== undefined && b !== undefined && a.ino !== 0n &&
  a.dev === b.dev && a.ino === b.ino;

function cpReferent(path) {
  // The optional identity comparison should not make a symlink uncopyable
  // when only its target cannot be opened.
  try { return nodeFs.statSync(path, optionalCpStat); }
  catch { return undefined; }
}

// The same copy policy drives both APIs. Each yield hands the driver either
// a completed synchronous result or a worker promise.
function* copyEntry(src, dest, o, asyncCopy) {
  const p = pathMod();
  const io = asyncCopy ? fsPromises : nodeFs;
  const call = (name, ...args) => io[asyncCopy ? name : name + "Sync"](...args);
  const stat = asyncCopy
    ? (path, options) => asyncStat(o.dereference ? "stat" : "lstat", path, options)
    : (o.dereference ? nodeFs.statSync : nodeFs.lstatSync);
  const referent = asyncCopy ? path => asyncStat("stat", path, optionalCpStat).catch(() => undefined) : cpReferent;
  const srcIdentity = yield stat(src, { bigint: true });
  const destIdentity = yield stat(dest, optionalCpStat);
  const directory = srcIdentity.isDirectory();
  const copyLink = srcIdentity.isSymbolicLink() && !o.dereference;
  const same = () => cpError(asyncCopy, "ERR_FS_CP_EINVAL", 22, dest, "src and dest cannot be the same");
  const sameName = src === dest || (process.platform === "win32" && p.relative(src, dest) === "");
  if (sameName || sameCpEntry(srcIdentity, destIdentity)) throw same();
  // Node's synchronous path also compares referents. The async path can replace
  // a destination symlink to the source, but it cannot replace the very file
  // needed by a source link.
  if (!o.dereference && destIdentity && (copyLink || destIdentity.isSymbolicLink())) {
    const srcTarget = copyLink ? (yield referent(src)) : srcIdentity;
    const destTarget = destIdentity.isSymbolicLink() ? (yield referent(dest)) : destIdentity;
    if (sameCpEntry(srcTarget, destTarget)) {
      if (!asyncCopy) throw same();
      if (copyLink && !destIdentity.isSymbolicLink()) {
        const target = p.resolve(p.dirname(src), (yield call("readlink", src)));
        throw Object.assign(fsError("EEXIST", "symlink", target, "file already exists"), {
          errno: -17,
          dest,
        });
      }
    }
  }
  if (destIdentity && directory !== destIdentity.isDirectory()) {
    throw directory
      ? cpError(asyncCopy, "ERR_FS_CP_DIR_TO_NON_DIR", 21, dest, "cannot overwrite non-directory with directory")
      : cpError(asyncCopy, "ERR_FS_CP_NON_DIR_TO_DIR", 20, dest, "cannot overwrite directory with non-directory");
  }
  const alreadyExists = () => cpError(asyncCopy, "ERR_FS_CP_EEXIST", 17, dest, "destination already exists");
  const parent = p.dirname(dest);
  if (directory) {
    // Prevent recursive self-copies, including an alias of the source directory.
    // Walk existing ancestors even when intermediate directories are missing.
    const relative = p.relative(src, dest);
    let insideSource = relative === "" ||
      (relative !== ".." && !relative.startsWith(".." + p.sep) && !p.isAbsolute(relative));
    for (let ancestor = p.resolve(parent); !insideSource;) {
      insideSource = sameCpEntry(srcIdentity, (yield call("stat", ancestor, optionalCpStat)));
      const next = p.dirname(ancestor);
      if (next === ancestor) break;
      ancestor = next;
    }
    if (insideSource) {
      throw cpError(asyncCopy, "ERR_FS_CP_EINVAL", 22, dest, "cannot copy a directory inside itself");
    }
    if (!o.recursive) throw cpError(asyncCopy, "ERR_FS_EISDIR", 21, src, "recursive option not set for a directory");
    if (destIdentity && !o.force && o.errorOnExist) throw alreadyExists();
    yield call("mkdir", dest, { recursive: true });
    return yield call("readdir", src);
  }

  // A pipe or socket must not reach the unlink step. Stats exposes POSIX mode
  // bits even for BigIntStats, whose convenience methods do not recognize special files.
  const srcType = Number(srcIdentity.mode) & 0o170000;
  if (srcType === 0o010000 || srcType === 0o140000) {
    const fifo = srcType === 0o010000;
    throw cpError(asyncCopy, fifo ? "ERR_FS_CP_FIFO_PIPE" : "ERR_FS_CP_SOCKET", 22,
                  dest, fifo ? "cannot copy a FIFO pipe" : "cannot copy a socket file");
  }
  if (!o.force && destIdentity) {
    if (o.errorOnExist) throw alreadyExists();
    return;
  }
  if (copyLink) {
    // Keep existing link-copy semantics; the data copy rules below apply to a
    // regular file or a dereferenced source.
    const target = (yield call("readlink", src));
    if (destIdentity) yield call("unlink", dest);
    yield call("symlink", target, dest);
    return;
  }
  if (parent !== ".") yield call("mkdir", parent, { recursive: true });
  // With force, replace the directory entry, not the data behind a link or
  // the inode of a read-only file. Windows Stats do not identify hard links;
  // retain the old behavior there until we can safely compare file identities.
  const srcStat = o.preserveTimestamps ? (yield call("stat", src)) : undefined;
  if (destIdentity && process.platform !== "win32") yield call("unlink", dest);
  // A dangling link is a missing referent with dereference:true. In that
  // mode copyFile follows the link, just as it did before.
  // Until Windows can compare file identities, it still copies into an existing
  // file directly. Only that path needs to mask COPYFILE_EXCL on forced copies.
  const mode = destIdentity && process.platform === "win32"
    ? o.mode & ~nodeFs.constants.COPYFILE_EXCL : o.mode;
  yield call("copyFile", src, dest, mode);
  if (srcStat) {
    yield call("utimes", dest, srcStat.atimeMs / 1000, srcStat.mtimeMs / 1000);
  }
}
function cpSyncImpl(src, dest, o) {
  if (o.filter && !o.filter(src, dest)) return;
  const steps = copyEntry(src, dest, o, false);
  let step = steps.next();
  while (!step.done) step = steps.next(step.value);
  const entries = step.value;
  if (!entries) return;
  const p = pathMod();
  for (const entry of entries) cpSyncImpl(p.join(src, entry), p.join(dest, entry), o);
}
async function cpAsyncImpl(src, dest, o) {
  if (o.filter && !await o.filter(src, dest)) return;
  const steps = copyEntry(src, dest, o, true);
  let step = steps.next();
  while (!step.done) step = steps.next(await step.value);
  const entries = step.value;
  if (!entries) return;
  const p = pathMod();
  for (const entry of entries) await cpAsyncImpl(p.join(src, entry), p.join(dest, entry), o);
}
async function cpPromise(src, dest, options) {
  return cpAsyncImpl(toPath(src), toPath(dest), cpOptions(options));
}
nodeFs.cpSync = function (src, dest, options) {
  const o = cpOptions(options);
  cpSyncImpl(toPath(src), toPath(dest), o);
};
nodeFs.cp = function (src, dest, options, cb) {
  if (typeof options === "function") { cb = options; options = undefined; }
  assertCallback(cb);
  const o = cpOptions(options);
  // Convert paths before scheduling the copy, so a malformed file URL throws
  // to the caller instead of escaping the asynchronous callback.
  src = toPath(src);
  dest = toPath(dest);
  deliverFs(cpAsyncImpl(src, dest, o), cb);
};

// ---- glob / globSync ----
// Translate a glob pattern to an anchored RegExp. '**' crosses path separators, '*' does not,
// '?' is a single non-separator char, and '[...]' is a character class.
function globToRegExp(glob) {
  let re = "";
  for (let i = 0; i < glob.length; i++) {
    const c = glob[i];
    if (c === "*") {
      if (glob[i + 1] === "*") {
        i++;
        if (glob[i + 1] === "/") { i++; re += "(?:[^/]*/)*"; }
        else re += ".*";
      } else re += "[^/]*";
    } else if (c === "?") {
      re += "[^/]";
    } else if (c === "[") {
      let j = i + 1;
      let cls = "";
      if (glob[j] === "!" || glob[j] === "^") { cls += "^"; j++; }
      while (j < glob.length && glob[j] !== "]") { cls += glob[j] === "\\" ? "\\\\" : glob[j]; j++; }
      if (j >= glob.length) { re += "\\["; } else { re += "[" + cls + "]"; i = j; }
    } else if (".+^${}()|\\/".includes(c)) {
      re += "\\" + c;
    } else {
      re += c;
    }
  }
  return new RegExp("^" + re + "$");
}

function globWalker(pattern, options) {
  const o = options || {};
  const p = pathMod();
  const cwd = o.cwd ? toPath(o.cwd) : process.cwd();
  const patterns = Array.isArray(pattern) ? pattern : [pattern];
  const regexes = patterns.map(globToRegExp);
  const excludes = typeof o.exclude === "function" ? o.exclude : null;
  const withTypes = !!o.withFileTypes;
  const results = [];
  function* walk(absDir, rel) {
    const entries = yield absDir;
    for (const [name, kind] of entries) {
      const relPath = rel ? rel + "/" + name : name;
      const matched = regexes.some((r) => r.test(relPath));
      if (matched && !(excludes && excludes(withTypes ? makeDirent(name, kind, absDir) : relPath))) {
        results.push(withTypes ? makeDirent(name, kind, absDir) : relPath);
      }
      if (kind === "dir") yield* walk(p.join(absDir, name), relPath);
    }
  }
  return { walk: walk(cwd, ""), results };
}
function globSyncImpl(pattern, options) {
  const { walk, results } = globWalker(pattern, options);
  let step = walk.next();
  while (!step.done) {
    let entries;
    try { entries = __node.readdirTypes(step.value); } catch { entries = []; }
    step = walk.next(entries);
  }
  return results;
}
async function globAsync(pattern, options) {
  const { walk, results } = globWalker(pattern, options);
  let step = walk.next();
  while (!step.done) {
    let entries;
    try { entries = await pathOp("scandir", step.value, false); } catch { entries = []; }
    step = walk.next(entries);
  }
  return results;
}
nodeFs.globSync = function (pattern, options) { return globSyncImpl(pattern, options); };
nodeFs.glob = callbackify(globAsync);

// ---- opendir / Dir ----
function dirClosedError() {
  const error = new Error("Directory handle was closed");
  error.code = "ERR_DIR_CLOSED";
  return error;
}

class Dir {
  constructor(path, entries) {
    this.path = path;
    this._entries = entries;
    this._i = 0;
  }
  readSync() {
    if (this._entries === null) throw dirClosedError();
    if (this._i >= this._entries.length) return null;
    return this._entries[this._i++];
  }
  read(cb) {
    if (cb) {
      const next = this.readSync();
      process.nextTick(() => cb(null, next));
      return;
    }
    if (this._entries === null) return Promise.reject(dirClosedError());
    return Promise.resolve(this.readSync());
  }
  closeSync() {
    if (this._entries === null) throw dirClosedError();
    this._entries = null;
  }
  close(cb) {
    const error = this._entries === null ? dirClosedError() : null;
    this._entries = null;
    if (cb) { process.nextTick(() => cb(error)); return; }
    return error ? Promise.reject(error) : Promise.resolve();
  }
  async *[Symbol.asyncIterator]() {
    try {
      let entry;
      while ((entry = await this.read()) !== null) yield entry;
    } finally {
      await this.close();
    }
  }
}
function opendirSyncImpl(path) {
  const p = toPath(path);
  const entries = __node.readdirTypes(p).map(([name, kind]) => makeDirent(name, kind, p));
  return new Dir(p, entries);
}
nodeFs.opendirSync = function (path, options) { return opendirSyncImpl(path); };
// ---- openAsBlob ----
nodeFs.openAsBlob = async function (path, options) {
  try {
    const file = pathMod().resolve(toPath(path));
    const original = await fsPromises.stat(file);
    async function checkFile() {
      let current;
      try { current = await fsPromises.stat(file); } catch { /* removed or inaccessible */ }
      if (!current || current.dev !== original.dev || current.ino !== original.ino ||
          current.size !== original.size || current.mtimeMs !== original.mtimeMs ||
          current.ctimeMs !== original.ctimeMs) {
        throw new DOMException("The backing file has changed", "NotReadableError");
      }
    }
    // Keep the buffered Blob representation, including for slices, but check
    // the original file when a consumer actually reads the snapshot.
    class FileBlob extends Blob {
      async text() { await checkFile(); return super.text(); }
      async arrayBuffer() { await checkFile(); return super.arrayBuffer(); }
      async bytes() { await checkFile(); return super.bytes(); }
      slice(start, end, type) {
        const part = super.slice(start, end, type);
        return new FileBlob([part], { type: part.type });
      }
      stream() {
        return new ReadableStream({
          pull: async controller => {
            try {
              await checkFile();
              const chunk = super.stream().getReader()._readSync();
              if (!chunk.done) controller.enqueue(chunk.value);
              controller.close();
            } catch (error) {
              controller.error(error);
            }
          },
        });
      }
    }
    const bytes = await readFileAsync(file);
    return Promise.resolve(new FileBlob([bytes], { type: (options && options.type) || "" }));
  } catch (e) {
    return Promise.reject(e);
  }
};

// ---- watchFile / unwatchFile (real, polling; Node's watchFile is polling too) ----
const fileWatchers = new Map();
function zeroStats(kind) {
  return makeStats({
    dev: 0, ino: 0, mode: 0, nlink: 0, uid: 0, gid: 0, rdev: 0, size: 0,
    blksize: 0, blocks: 0, atimeMs: 0, mtimeMs: 0, ctimeMs: 0, birthtimeMs: 0, kind,
  });
}
async function pollStat(p) {
  try { return await asyncStat("stat", p); } catch { return zeroStats("other"); }
}
class StatWatcher extends __builtins.get("events") {
  constructor() { super(); this._handle = null; }
  start() {}
  stop() {}
  ref() { return this; }
  unref() { return this; }
}
nodeFs.watchFile = function (filename, options, listener) {
  if (typeof options === "function") { listener = options; options = {}; }
  const interval = (options && options.interval) || 5007;
  const p = toPath(filename);
  let entry = fileWatchers.get(p);
  if (!entry) {
    const watcher = new StatWatcher();
    entry = { watcher, listeners: new Set(), polling: false };
    fileWatchers.set(p, entry);
    const poll = () => {
      if (entry.polling) return;
      entry.polling = true;
      deliverFs(pollStat(p), (_, cur) => {
        entry.polling = false;
        // An unwatch followed by a new watch must discard the old result.
        if (fileWatchers.get(p) !== entry) return;
        const prev = entry.prev;
        if (!prev || cur.mtimeMs !== prev.mtimeMs || cur.size !== prev.size) {
          entry.prev = cur;
          if (prev) watcher.emit("change", cur, prev);
        }
      });
    };
    poll();
    entry.timer = setInterval(poll, interval);
    if (entry.timer && entry.timer.unref) entry.timer.unref();
  }
  if (listener && !entry.listeners.has(listener)) {
    entry.listeners.add(listener);
    entry.watcher.on("change", listener);
  }
  return entry.watcher;
};
nodeFs.unwatchFile = function (filename, listener) {
  const p = toPath(filename);
  const entry = fileWatchers.get(p);
  if (!entry) return;
  for (const registered of entry.listeners) {
    if (!listener || registered === listener) {
      entry.watcher.removeListener("change", registered);
      entry.listeners.delete(registered);
    }
  }
  if (entry.listeners.size === 0) {
    if (entry.timer) clearInterval(entry.timer);
    fileWatchers.delete(p);
  }
};
// Event-based watch (inotify/FSEvents) has no host backend — throw honestly, never no-op.
nodeFs.watch = function (filename, options, listener) {
  throw fsError("ENOSYS", "watch", toPath(filename), "fs.watch requires a filesystem-event backend that is not available");
};

// ---- ReadStream / WriteStream (real, over the stream module + fd ops) ----
const StreamMod = __builtins.get("stream");
function normalizeStreamOpts(options) {
  if (typeof options === "string") return { encoding: options };
  return options || {};
}

// Open and announce the descriptor before dispatching even an empty end().
// A destroy during open still needs the resulting descriptor for cleanup.
function openStream(stream, options, state) {
  stream._ownFd = options.fd == null;
  stream._autoClose = options.autoClose !== false;
  stream.fd = options.fd ?? null;
  const opening = stream._ownFd ? openAsync(stream.path, stream.flags, options.mode)
    : Promise.resolve(stream.fd);
  stream._opening = new Promise(resolve => {
    deliverFs(opening, (error, fd) => {
      if (error) stream.destroy(error);
      else {
        stream.fd = fd;
        if (!state.destroyed) stream.emit("open", fd);
        if (!state.destroyed) stream.emit("ready");
      }
      resolve();
    });
  });
}

async function closeStream(stream) {
  await stream._opening;
  // A worker may still be using a duplicate with a shared cursor. Even for
  // borrowed descriptors, wait until the caller can safely reuse it.
  if (stream._io) {
    try { await stream._io; } catch {} // reported by the operation
  }
  if (!stream._ownFd || !stream._autoClose || stream.fd == null) return;
  const fd = stream.fd;
  stream.fd = null;
  await fileOp("close", fd);
}

function ReadStream(path, options) {
  if (!(this instanceof ReadStream)) return new ReadStream(path, options);
  const o = normalizeStreamOpts(options);
  StreamMod.Readable.call(this, { encoding: o.encoding, highWaterMark: o.highWaterMark });
  this.path = path;
  this.flags = o.flags || "r";
  this.bytesRead = 0;
  this.pos = o.start;
  this._end = o.end == null ? Infinity : o.end;
  this._chunk = o.highWaterMark || 65536;
  this._wanted = 0;
  openStream(this, o, this._readableState);
  this._opening.then(() => {
    this._ready = true;
    this._pump();
  });
  this.once("end", () => this.destroy());
}
defineMethods(ReadStream, class extends StreamMod.Readable {
  resume() {
    super.resume();
    // Let Readable drain any buffered data first.
    queueMicrotask(() => this._pump());
    return this;
  }
  read(size) {
    const chunk = super.read(size);
    this._wanted = chunk === null ? Number(size || 0) : 0;
    this._pump();
    return chunk;
  }
  _pump() {
    const state = this._readableState;
    if (!this._ready || this._io || state.destroyed || state.ended) return;
    if (!state.flowing && state.length >= this._wanted) {
      if (state.flowing === false || state.length >= this._chunk) return;
    }
    // Without start, use the shared cursor and count end from the first byte read.
    const remaining = this._end - (this.pos ?? this.bytesRead) + 1;
    if (remaining <= 0) { this.push(null); return; }
    this._io = fileOp("read", this.fd, Math.min(this._chunk, remaining), this.pos ?? -1);
    deliverFs(this._io, (error, bytes) => {
      this._io = null;
      if (state.destroyed) return;
      if (error) { this.destroy(error); return; }
      if (!bytes.length) { this.push(null); return; }
      if (this.pos != null) this.pos += bytes.length;
      this.bytesRead += bytes.length;
      this.push(Buffer.from(bytes.buffer, bytes.byteOffset, bytes.length));
      this._pump();
    });
  }
  destroy(error) {
    const state = this._readableState;
    if (state.destroyed) return this;
    state.destroyed = true;
    this.readable = false;
    if (error) state.errored = error;
    deliverFs(closeStream(this), closeError => {
      const reason = error || closeError;
      if (reason) this.emit("error", reason);
      this.emit("close");
    });
    return this;
  }
  close(cb) {
    if (cb) this.once("close", cb);
    this._autoClose = true;
    this.destroy();
  }
});

function WriteStream(path, options) {
  if (!(this instanceof WriteStream)) return new WriteStream(path, options);
  const o = normalizeStreamOpts(options);
  StreamMod.Writable.call(this, { defaultEncoding: o.encoding, highWaterMark: o.highWaterMark });
  this._writableState.cancelFileWrites = true;
  this.path = path;
  this.flags = o.flags || "w";
  this.bytesWritten = 0;
  this.pos = o.start;
  openStream(this, o, this._writableState);
  this.on("finish", () => {
    if (this._autoClose) this.destroy();
  });
}
defineMethods(WriteStream, class extends StreamMod.Writable {
  _write(chunk, encoding, cb) {
    const buf = toBuffer(chunk, encoding);
    this._opening.then(() => {
      if (this._writableState.destroyed) return;
      this._io = fileOp("write", this.fd, buf, this.pos ?? -1).then(n => {
        this.bytesWritten += n;
        if (this.pos != null) this.pos += n;
      });
      deliverFs(this._io, error => {
        this._io = null;
        // File destruction owns the active and queued callbacks after cancellation.
        if (!this._writableState.destroyed) cb(error);
      });
    });
  }
  _closeOwnedFd() {
    return this._closing ??= closeStream(this);
  }
  _final(cb) {
    deliverFs(this._closeOwnedFd(), cb);
  }
  close(cb) {
    if (cb) this.once("close", cb);
    this.end();
  }
});

nodeFs.createReadStream = function (path, options) { return new ReadStream(path, options); };
nodeFs.createWriteStream = function (path, options) { return new WriteStream(path, options); };

// Constants a few tools read (fs.constants / accessSync flags).
nodeFs.constants = {
  F_OK: 0, R_OK: 4, W_OK: 2, X_OK: 1,
  O_RDONLY: 0, O_WRONLY: 1, O_RDWR: 2,
  O_CREAT: 0x200, O_EXCL: 0x800, O_NOCTTY: 0x20000, O_TRUNC: 0x400, O_APPEND: 0x8,
  O_DIRECTORY: 0x100000, O_NOFOLLOW: 0x100, O_SYNC: 0x80, O_DSYNC: 0x400000,
  O_SYMLINK: 0x200000, O_NONBLOCK: 0x4,
  S_IFMT: 0xf000, S_IFREG: 0x8000, S_IFDIR: 0x4000, S_IFCHR: 0x2000, S_IFBLK: 0x6000,
  S_IFIFO: 0x1000, S_IFLNK: 0xa000, S_IFSOCK: 0xc000,
  S_IRWXU: 0x1c0, S_IRUSR: 0x100, S_IWUSR: 0x80, S_IXUSR: 0x40,
  S_IRWXG: 0x38, S_IRGRP: 0x20, S_IWGRP: 0x10, S_IXGRP: 0x8,
  S_IRWXO: 0x7, S_IROTH: 0x4, S_IWOTH: 0x2, S_IXOTH: 0x1,
  COPYFILE_EXCL: 1, COPYFILE_FICLONE: 2, COPYFILE_FICLONE_FORCE: 4,
  UV_FS_O_FILEMAP: 0,
};

// Top-level access-mode constants (Node re-exports these on the module object).
nodeFs.F_OK = nodeFs.constants.F_OK;
nodeFs.R_OK = nodeFs.constants.R_OK;
nodeFs.W_OK = nodeFs.constants.W_OK;
nodeFs.X_OK = nodeFs.constants.X_OK;

// Class exports.
nodeFs.Stats = Stats;
nodeFs.Dirent = Dirent;
nodeFs.Dir = Dir;
nodeFs.StatWatcher = StatWatcher;
nodeFs.ReadStream = ReadStream;
nodeFs.WriteStream = WriteStream;
nodeFs.FileReadStream = ReadStream;
nodeFs.FileWriteStream = WriteStream;

// Buffered UTF-8 log writer. Lumen's descriptor writes consume the full buffer.
// Defer non-sync batches to the next tick so consecutive writes share one flush.
class Utf8Stream extends __builtins.get("events") {
  constructor(options = {}) {
    super();
    const { fd, minLength = 0, maxLength = 0, periodicFlush = 0, mode,
      sync = false, fsync = false, append = true, mkdir = false, contentMode = "utf8" } = options;
    if (typeof fd !== "string" && !(Number.isInteger(fd) && fd >= 0)) {
      throw new TypeError("fd must be a file path or a non-negative integer");
    }
    for (const n of [minLength, maxLength, periodicFlush]) {
      if (!Number.isInteger(n) || n < 0) throw new RangeError("Expected a non-negative integer");
    }
    if (contentMode !== "utf8" && contentMode !== "buffer") throw new TypeError("Invalid contentMode");
    Object.assign(this, { minLength, maxLength, periodicFlush, mode, sync, fsync, append, mkdir, contentMode });
    this._chunks = [];
    this._length = 0;
    this._closed = false;
    this.writing = false;
    this.file = typeof fd === "string" ? fd : null;
    this.fd = this.file === null ? fd : this._open(fd);
    if (periodicFlush) this._timer = setInterval(() => this.flush(), periodicFlush);
    process.nextTick(() => { if (!this._closed) this.emit("ready"); });
  }
  _open(file) {
    if (this.mkdir) nodeFs.mkdirSync(__builtins.get("path").dirname(file), { recursive: true });
    return nodeFs.openSync(file, this.append ? "a" : "w", this.mode);
  }
  write(data) {
    if (this._closed) throw new Error("Stream is closed");
    if (this.contentMode === "utf8" ? typeof data !== "string" : !Buffer.isBuffer(data)) {
      throw new TypeError("Invalid data for " + this.contentMode + " stream");
    }
    const bytes = typeof data === "string" ? Buffer.from(data) : data;
    if (this.maxLength && this._length + bytes.length > this.maxLength) {
      this.emit("drop", data);
      return this._length < Math.max(16387, this.minLength);
    }
    if (!bytes.length) return true;
    this._chunks.push(bytes);
    this._length += bytes.length;
    if (this._length > this.minLength) {
      if (this.sync) this.flushSync();
      else if (!this.writing) {
        this.writing = true;
        process.nextTick(() => {
          this.writing = false;
          if (!this._closed) this.flush();
        });
      }
    }
    return this._length < Math.max(16387, this.minLength);
  }
  flushSync() {
    if (!this._length) return;
    const bytes = Buffer.concat(this._chunks);
    if (this.file === null && (this.fd === 1 || this.fd === 2)) {
      (this.fd === 1 ? process.stdout : process.stderr).write(bytes);
    } else {
      nodeFs.writeSync(this.fd, bytes);
      if (this.fsync) nodeFs.fsyncSync(this.fd);
    }
    this._chunks = [];
    this._length = 0;
  }
  flush(cb) {
    try { this.flushSync(); }
    catch (e) { if (cb) cb(e); else this.emit("error", e); return; }
    if (cb) cb();
    this.emit("drain");
  }
  reopen(file = this.file) {
    if (this._closed || typeof file !== "string") throw new Error("Cannot reopen stream");
    this.flushSync();
    const next = this._open(file);
    this._closeFd();
    this.file = file;
    this.fd = next;
    process.nextTick(() => { if (!this._closed) this.emit("ready"); });
  }
  _closeFd() {
    if (this.file !== null || this.fd > 2) nodeFs.closeSync(this.fd);
  }
  end() {
    if (this._closed) return;
    try { this.flushSync(); }
    catch (e) { this.destroy(); this.emit("error", e); return; }
    process.nextTick(() => this.emit("finish"));
    this.destroy();
  }
  destroy() {
    if (this._closed) return;
    this._closed = true;
    if (this._timer) clearInterval(this._timer);
    this._chunks = [];
    this._length = 0;
    this._closeFd();
    process.nextTick(() => this.emit("close"));
  }
}
nodeFs.Utf8Stream = Utf8Stream;

// ---- Promises API ----
// A FileHandle over an open fd, mirroring node:fs/promises' FileHandle.
class FileHandle {
  constructor(fd) { this.fd = fd; }
  async read(buffer, offset, length, position) {
    if (buffer != null && typeof buffer === "object" && !ArrayBuffer.isView(buffer)) {
      const opts = buffer;
      buffer = opts.buffer || Buffer.alloc(16384);
      [offset, length, position] = resolveReadParams(buffer, opts);
    }
    const bytesRead = await readAsync(this.fd, buffer, offset, length, position);
    return { bytesRead, buffer };
  }
  async write(buffer, offset, length, position) {
    const bytesWritten = await writeAsync(this.fd, buffer, offset, length, position);
    return { bytesWritten, buffer };
  }
  async readv(buffers, position) {
    return { bytesRead: await vectorAsync(false, this.fd, buffers, position), buffers };
  }
  async writev(buffers, position) {
    return { bytesWritten: await vectorAsync(true, this.fd, buffers, position), buffers };
  }
  readFile(options) { return readFilePromise(this.fd, options); }
  writeFile(data, options) { return writeFileAsync(this.fd, data, options, false); }
  appendFile(data, options) { return writeFileAsync(this.fd, data, options, true); }
  async chmod(mode) { return fileOp("fchmod", this.fd, parseRequiredMode(mode)); }
  async chown(uid, gid) { return fileOp("fchown", this.fd, Number(uid), Number(gid)); }
  stat(options) { return asyncStat("fstat", this.fd, options); }
  async truncate(len) { return fileOp("ftruncate", this.fd, truncateLength(len)); }
  async utimes(a, m) { return fileOp("futimes", this.fd, toUnixSeconds(a), toUnixSeconds(m)); }
  sync() { return fileOp("fsync", this.fd); }
  datasync() { return fileOp("fdatasync", this.fd); }
  async close() {
    if (this.fd == null) return;
    const fd = this.fd;
    this.fd = null;
    await fileOp("close", fd);
  }
  createReadStream(options) { return new ReadStream(null, { ...normalizeStreamOpts(options), fd: this.fd, autoClose: false }); }
  createWriteStream(options) { return new WriteStream(null, { ...normalizeStreamOpts(options), fd: this.fd, autoClose: false }); }
  [Symbol.asyncDispose]() { return this.close(); }
}

async function readFileAsync(path, options) {
  if (path instanceof FileHandle) path = path.fd;
  const enc = encOf(options);
  if (options?.buffer !== undefined) {
    validateReadFileBuffer(options.buffer);
    return withFile(path, options.flag || "r", undefined, fd => readFileIntoAsync(fd, options));
  }
  let bytes;
  if (typeof path === "number" || (path instanceof Uint8Array && process.platform !== "win32")) {
    bytes = await withFile(path, options?.flag || "r", undefined, fd => fileOp("readFile", fd));
    bytes = new Buffer(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  } else {
    const p = toPath(path);
    if ((enc === "utf8" || enc === "utf-8") && fsBinding.readFileUtf8 !== defaultReadFileUtf8) {
      return fsBinding.readFileUtf8(p, 0);
    }
    bytes = await new Promise((resolve, reject) => {
      __node.readBytesAsync(p, (error, data) => error ? reject(error) : resolve(data), Buffer.prototype);
    });
  }
  return enc ? bytes.toString(enc) : bytes;
}

let pendingFileReads = 0;
async function readFilePromise(path, options) {
  pendingFileReads++;
  try { return await readFileAsync(path, options); }
  finally { pendingFileReads--; }
}
async function writeStream(path, source, options) {
  // The source open can fail before the destination open has completed and
  // the async iterator has installed its error listener.
  let sourceError;
  const rememberError = error => { sourceError = error; };
  if (source instanceof ReadStream) source.once("error", rememberError);
  try {
    await withFile(path, options?.flag || "w", options?.mode, async fd => {
      if (sourceError) throw sourceError;
      for await (const chunk of source) await writeFileAsync(fd, chunk, options, false);
    });
  } finally {
    if (source instanceof ReadStream) source.removeListener("error", rememberError);
  }
}

const fsPromises = {
  readFile: readFilePromise,
  async writeFile(path, data, options) {
    if (typeof data?.[Symbol.asyncIterator] === "function") return writeStream(path, data, options);
    return writeFileAsync(path, data, options, false);
  },
  appendFile: (path, data, options) => writeFileAsync(path, data, options, true),
  async open(path, flags, mode) { return new FileHandle(await openAsync(path, flags, mode)); },
  async mkdir(path, options) { return pathOp("mkdir", ...mkdirArgs(path, options)); },
  async rmdir(path, options) { return pathOp("rm", toPath(path), !!options?.recursive, false, true); },
  async rm(path, options) { return pathOp("rm", toPath(path), !!options?.recursive, !!options?.force); },
  readdir: readdirAsync,
  async unlink(path) { return pathOp("unlink", toPath(path)); },
  async rename(from, to) { return pathOp("rename", toPath(from), toPath(to)); },
  async copyFile(from, to, mode) { return pathOp("copyfile", openPath(from), openPath(to), parseCopyMode(mode)); },
  async link(from, to) { return pathOp("link", toPath(from), toPath(to)); },
  cp: cpPromise,
  stat: (path, options) => asyncStat("stat", path, options),
  async lstat(path, options) { return asyncStat("lstat", path, { bigint: options?.bigint }); },
  async statfs(path) { return pathOp("statfs", toPath(path)); },
  async readlink(path, options) {
    const encode = pathEncoder(options);
    return encode(await pathOp("readlink", toPath(path)));
  },
  async symlink(target, path, type) { return pathOp("symlink", ...symlinkArgs(target, path, type)); },
  async access(path) { return pathOp("access", toPath(path)); },
  async chmod(path, mode) { return pathOp("chmod", toPath(path), parseRequiredMode(mode)); },
  async lchmod(path, mode) { return pathOp("lchmod", toPath(path), parseRequiredMode(mode)); },
  async chown(path, uid, gid) { return pathOp("chown", toPath(path), Number(uid), Number(gid)); },
  async lchown(path, uid, gid) { return pathOp("lchown", toPath(path), Number(uid), Number(gid)); },
  async utimes(path, a, m) { return pathOp("utimes", toPath(path), toUnixSeconds(a), toUnixSeconds(m)); },
  async lutimes(path, a, m) { return pathOp("lutimes", toPath(path), toUnixSeconds(a), toUnixSeconds(m)); },
  async truncate(path, len) {
    return withFile(path, "r+", undefined, fd => fileOp("ftruncate", fd, truncateLength(len)));
  },
  async mkdtemp(prefix, options) {
    const encode = pathEncoder(options);
    return encode(await pathOp("mkdtemp", toPath(prefix)));
  },
  async mkdtempDisposable(prefix, options) {
    const encode = pathEncoder(options);
    const dir = await fsPromises.mkdtemp(prefix);
    const fullPath = pathMod().resolve(dir);
    const remove = () => fsPromises.rm(fullPath, { recursive: true });
    return { __proto__: null, path: encode(dir), remove, [Symbol.asyncDispose]: remove };
  },
  async realpath(path, options) {
    const encode = pathEncoder(options);
    return encode(await pathOp("realpath", toPath(path)));
  },
  async opendir(path) {
    const p = toPath(path);
    const entries = await pathOp("scandir", p, false);
    return new Dir(p, entries.map(([name, kind]) => makeDirent(name, kind, p)));
  },
  glob: (pattern, options) => {
    return (async function* () { for (const m of await globAsync(pattern, options)) yield m; })();
  },
  watch: (filename, options) => {
    throw fsError("ENOSYS", "watch", toPath(filename), "fs.watch requires a filesystem-event backend that is not available");
  },
  FileHandle,
};

nodeFs.promises = fsPromises;
fsPromises.constants = nodeFs.constants;

__builtins.set("fs", nodeFs);
// `node:fs/promises` is the promises API as its own module.
__builtins.set("fs/promises", fsPromises);
