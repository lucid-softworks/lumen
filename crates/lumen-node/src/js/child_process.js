// node:child_process over the __child native ops (real std::process subprocesses). spawn returns a
// ChildProcess (EventEmitter) whose stdout/stderr are Readable node streams pumped by one-shot
// reads and whose stdin is a Writable; exec*/spawnSync build on that or the synchronous execSync
// op. `fork` re-execs the current Lumen
// binary and carries line-framed IPC over its piped stdin/stdout.

const EventEmitter = __builtins.get("events");

// Normalize the stdio option to a 3-tuple of "pipe" | "inherit" | "ignore".
function normalizeStdio(stdio, sync = false) {
  if (stdio === "inherit") return ["inherit", "inherit", "inherit"];
  if (stdio === "ignore") return ["ignore", "ignore", "ignore"];
  if (Array.isArray(stdio)) {
    return [0, 1, 2].map((i) => {
      const v = stdio[i];
      if (sync && typeof v === "number" && v !== -1) {
        if (!Number.isInteger(v) || v < 0 || v > 0xffffffff) throw new RangeError("Invalid stdio descriptor");
        return "fd:" + v;
      }
      return v === "inherit" || v === "ignore" ? v : "pipe";
    });
  }
  return ["pipe", "pipe", "pipe"];
}

// env object -> array of [key, value] pairs (default to this worker’s environment).
function envPairs(env) {
  env ??= process.env;
  if (!env || typeof env !== "object") return undefined;
  const pairs = [];
  for (const key of Object.keys(env)) {
    const value = env[key];
    if (value !== undefined) pairs.push([key, String(value)]);
  }
  return pairs;
}

// Pipe methods are chainable, like the Socket instances returned by Node.
function pipeHandle(stream, childId, fd) {
  stream.ref = function () { __child.setRef(childId, fd, true); return this; };
  stream.unref = function () { __child.setRef(childId, fd, false); return this; };
  return stream;
}

function makeReadable(childId, which, onIpcMessage) {
  const { Readable } = __builtins.get("stream");
  const stream = new Readable({ read() {} });
  let pending = "";
  const pump = (async () => {
    for (;;) {
      const chunk = await new Promise((resolve, reject) => __child.read(childId, which, resolve, reject));
      if (chunk === null) {
        if (pending) stream.push(Buffer.from(pending));
        stream.push(null);
        return;
      }
      if (!onIpcMessage) {
        stream.push(Buffer.from(chunk));
        continue;
      }
      pending += Buffer.from(chunk).toString("utf8");
      for (;;) {
        const newline = pending.indexOf("\n");
        if (newline < 0) break;
        const line = pending.slice(0, newline);
        pending = pending.slice(newline + 1);
        if (line.startsWith(IPC_PREFIX)) {
          try {
            onIpcMessage(line);
          } catch (error) {
            stream.destroy(error);
            return;
          }
        } else {
          stream.push(Buffer.from(line + "\n"));
        }
      }
    }
  })().catch((e) => stream.destroy(e));
  // A fork may have no stdout consumer. Wait for the pipe pump itself,
  // since Readable's end event can depend on draining ordinary output.
  if (onIpcMessage) stream._ipcDone = pump;
  else stream._pumpDone = pump;
  return pipeHandle(stream, childId, which);
}

function makeWritable(childId, ipc = false) {
  // Child stdin is a socket with the readable side disabled. Keep the
  // readable encoding independent from the encoding used by write().
  const { Duplex, Writable } = __builtins.get("stream");
  let writing = false;
  let closed = false;
  const closeStdin = () => {
    if (closed) return;
    __child.closeStdin(childId, ipc);
    closed = true;
  };
  const finishWriting = () => {
    writing = false;
    if (stream.destroyed) closeStdin();
  };
  const stream = new Duplex({
    write(chunk, enc, cb) {
      const bytes = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk, typeof enc === "string" ? enc : "utf8");
      const done = (error) => {
        finishWriting();
        cb(error);
      };
      writing = true;
      try { __child.write(childId, bytes, () => done(), done, ipc); }
      catch (error) { finishWriting(); throw error; }
    },
    final(cb) {
      closeStdin();
      cb();
    },
  });
  stream.readable = false;
  stream._readableState.ended = true;
  // The native write holds the writer lock until its completion callback.
  stream._writableState.destroyResource = () => {
    if (!writing) closeStdin();
  };
  stream.destroy = Writable.prototype.destroy;
  return pipeHandle(stream, childId, ipc ? 4 : 0);
}

function ChildProcess(childId, pid, stdio, onIpcMessage, ipcFd, advanced) {
  EventEmitter.init.call(this);
  this._id = childId;
  this.pid = pid;
  this.killed = false;
  this.exitCode = null;
  this.signalCode = null;
  this.connected = false;
  // Public construction has no native handle, pipes or lifecycle events.
  if (childId === undefined) return;
  this.stdin = stdio[0] === "pipe" ? makeWritable(childId) : null;
  this.stdout = stdio[1] === "pipe" ? makeReadable(childId, 1, onIpcMessage) : null;
  this.stderr = stdio[2] === "pipe" ? makeReadable(childId, 2) : null;
  this.stdio = [this.stdin, this.stdout, this.stderr];
  this._advanced = advanced;
  this.connected = !!onIpcMessage || ipcFd >= 0;
  this._channel = ipcFd >= 0 ? makeWritable(childId, true) : this.stdin;
  let disconnected;
  if (ipcFd >= 0) {
    while (this.stdio.length <= ipcFd) this.stdio.push(null);
    disconnected = readChannel(this, childId).catch(err => this.emit("error", err))
      .then(() => this.disconnect());
  } else if (onIpcMessage) {
    disconnected = this.stdout._ipcDone.then(() => this.disconnect());
  }
  // Capture the original pipes before user code can replace the public streams.
  // IPC on stdout is already covered by disconnected.
  const pipes = [this.stdout?._pumpDone, this.stderr?._pumpDone, disconnected];
  queueMicrotask(() => this.emit("spawn"));
  new Promise((resolve, reject) =>
    __child.wait(childId, (code, signal) => resolve([code, signal]), reject)).then(
    ([code, signal]) => {
      this.exitCode = code;
      const signals = __builtins.get("os").constants.signals;
      this.signalCode = signal == null ? null : Object.keys(signals).find(key => signals[key] === signal) ?? null;
      this.emit("exit", code, this.signalCode);
      // Writable.destroy queues close once, ahead of the child's close.
      if (this.stdin) this.stdin.destroy();
      // The child can exit while another process still holds a pipe writer.
      // Wait for native EOF even when nobody consumes the readable stream.
      Promise.all(pipes).then(
        () => this.emit("close", code, this.signalCode),
        (err) => this.emit("error", err),
      );
    },
    (err) => this.emit("error", err),
  );
}
defineMethods(ChildProcess, class extends EventEmitter {
  kill(signal) {
    if (this._id === undefined) return false;
    const signals = __builtins.get("os").constants.signals;
    signal ??= "SIGTERM";
    const number = typeof signal === "string" ? signals[signal.toUpperCase()] : signal;
    if (number !== 0 && !Object.values(signals).includes(number)) {
      const error = new TypeError("Unknown signal: " + signal);
      error.code = "ERR_UNKNOWN_SIGNAL";
      throw error;
    }
    const sent = __child.kill(this._id, number);
    if (sent && number !== 0) this.killed = true;
    return sent;
  }
  ref() {
    if (this._id !== undefined) __child.setRef(this._id, 3, true);
  }
  unref() {
    if (this._id !== undefined) __child.setRef(this._id, 3, false);
  }
  send(message, sendHandle, options, callback) {
    if (typeof sendHandle === "function") callback = sendHandle;
    else if (typeof options === "function") callback = options;
    if (sendHandle != null && typeof sendHandle !== "function") {
      const error = new Error("child_process.fork handle transfer is not supported in lumen");
      if (callback) queueMicrotask(() => callback(error));
      else throw error;
      return false;
    }
    if (!this.connected || !this._channel) {
      const error = new Error("IPC channel is closed");
      error.code = "ERR_IPC_CHANNEL_CLOSED";
      if (callback) queueMicrotask(() => callback(error));
      else this.emit("error", error);
      return false;
    }
    let frame;
    try {
      if (this._channel === this.stdin) frame = encodeForkFrame(message, this._advanced);
      else if (this._advanced) frame = encodeAdvanced(message);
      else frame = JSON.stringify(message) + "\n";
    } catch (error) {
      if (callback) queueMicrotask(() => callback(error));
      else throw error;
      return false;
    }
    this._channel.write(frame, callback);
    return true;
  }
  disconnect() {
    if (!this.connected) return;
    this.connected = false;
    if (this._channel) this._channel.end();
    queueMicrotask(() => this.emit("disconnect"));
  }
});

async function readChannel(child, id) {
  let pending = Buffer.alloc(0);
  while (child.connected) {
    const chunk = await new Promise((resolve, reject) => __child.read(id, 4, resolve, reject));
    if (!chunk || !child.connected) break;
    pending = Buffer.concat([pending, Buffer.from(chunk)]);
    if (child._advanced) {
      while (child.connected && pending.length >= 4) {
        const size = pending.readUInt32BE(0);
        if (size < 3 || size > ipcLimit) throw new Error("Invalid advanced IPC length");
        if (pending.length < size + 4) break;
        child.emit("message", decodeAdvanced(pending.subarray(4, size + 4)), null);
        pending = pending.subarray(size + 4);
      }
      continue;
    }
    let end;
    while ((end = pending.indexOf(10)) >= 0) {
      child.emit("message", JSON.parse(pending.subarray(0, end).toString()), null);
      pending = pending.subarray(end + 1);
    }
  }
  if (child.connected && child._advanced && pending.length) throw new Error("Truncated advanced IPC message");
}

function shellCommand(command, args, shell) {
  const cmd = String(command);
  const argv = args.map(String);
  if (!shell) return [cmd, argv, false];
  const windows = process.platform === "win32";
  const file = typeof shell === "string" ? shell :
    windows ? process.env.ComSpec || process.env.COMSPEC || "cmd.exe" : "/bin/sh";
  const line = [cmd, ...argv].join(" ");
  if (windows && /(?:^|[\\/])cmd(?:\.exe)?$/i.test(file)) {
    return [file, ["/d", "/s", "/c", '"' + line + '"'], true];
  }
  return [file, ["-c", line], false];
}

function spawn(command, args, options) {
  if (!Array.isArray(args)) {
    options = args;
    args = [];
  }
  options = options || {};
  const [cmd, argv, verbatim] = shellCommand(command, args, options.shell);
  const stdio = normalizeStdio(options.stdio);
  const ipcFd = Array.isArray(options.stdio) ? options.stdio.indexOf("ipc") : -1;
  if (ipcFd >= 0 && options.stdio.lastIndexOf("ipc") !== ipcFd) {
    const error = new Error("Only one IPC pipe is allowed");
    error.code = "ERR_IPC_ONE_PIPE";
    throw error;
  }
  const advanced = options.serialization === "advanced";
  const info = __child.spawn(cmd, argv, options.cwd, envPairs(options.env), stdio,
    ipcFd, advanced ? "advanced" : "json", verbatim);
  let child;
  const onIpcMessage = options._ipc
    ? (line) => child.emit("message", decodeForkFrame(line, child._advanced), null)
    : undefined;
  child = new ChildProcess(info.childId, info.pid, stdio, onIpcMessage, ipcFd, advanced);
  return child;
}

// Collect a ChildProcess's stdout/stderr and invoke a Node-style callback.
function collect(child, encoding, callback) {
  const out = [];
  const err = [];
  if (child.stdout) child.stdout.on("data", (c) => out.push(c));
  if (child.stderr) child.stderr.on("data", (c) => err.push(c));
  let done = false;
  const finish = (error, code) => {
    if (done) return;
    done = true;
    const stdout = Buffer.concat(out);
    const stderr = Buffer.concat(err);
    const asText = (b) => (encoding && encoding !== "buffer" ? b.toString(encoding) : b);
    if (error) return callback(error, asText(stdout), asText(stderr));
    if (code !== 0) {
      const e = new Error(`Command failed with exit code ${code}`);
      e.code = code;
      return callback(e, asText(stdout), asText(stderr));
    }
    callback(null, asText(stdout), asText(stderr));
  };
  child.on("error", (e) => finish(e));
  child.on("close", (code) => finish(null, code));
}

function exec(command, options, callback) {
  if (typeof options === "function") {
    callback = options;
    options = {};
  }
  options = options || {};
  const child = spawn(command, { ...options, shell: options.shell || true });
  if (callback) collect(child, options.encoding ?? "utf8", callback);
  return child;
}

function execFile(file, args, options, callback) {
  if (typeof args === "function") {
    callback = args;
    args = [];
    options = {};
  } else if (typeof options === "function") {
    callback = options;
    options = {};
  }
  const child = spawn(file, args || [], options || {});
  if (callback) collect(child, (options && options.encoding) ?? "utf8", callback);
  return child;
}

// ---- synchronous variants ---------------------------------------------------------------------

function makeSyncResult(res, encoding) {
  const enc = encoding && encoding !== "buffer" ? encoding : null;
  const output = res.output.map(bytes => {
    if (bytes === null) return null;
    const buffer = Buffer.from(bytes);
    return enc ? buffer.toString(enc) : buffer;
  });
  return {
    pid: 0,
    status: res.status,
    signal: null,
    stdout: output[1],
    stderr: output[2],
    output,
  };
}

function execFileSync(file, args, options) {
  if (!Array.isArray(args)) {
    options = args;
    args = [];
  }
  options = options || {};
  const input = options.input ? (Buffer.isBuffer(options.input) ? options.input : Buffer.from(options.input)) : null;
  const env = envPairs(options.env ?? process.env);
  const res = __child.execSync(String(file), (args || []).map(String), input, options.cwd, normalizeStdio(options.stdio, true), env);
  if (res.status !== 0 && res.status !== null) {
    const e = new Error(`Command failed: ${file}`);
    e.status = res.status;
    e.stdout = Buffer.from(res.stdout);
    e.stderr = Buffer.from(res.stderr);
    throw e;
  }
  const enc = (options.encoding && options.encoding !== "buffer") ? options.encoding : null;
  const out = Buffer.from(res.stdout);
  return enc ? out.toString(enc) : out;
}

function execSync(command, options) {
  options = options || {};
  const input = options.input ? (Buffer.isBuffer(options.input) ? options.input : Buffer.from(options.input)) : null;
  const env = envPairs(options.env ?? process.env);
  const [cmd, argv, verbatim] = shellCommand(command, [], options.shell || true);
  const res = __child.execSync(cmd, argv, input, options.cwd, normalizeStdio(options.stdio, true), env, verbatim);
  if (res.status !== 0 && res.status !== null) {
    const e = new Error(`Command failed: ${command}`);
    e.status = res.status;
    e.stderr = Buffer.from(res.stderr);
    throw e;
  }
  const enc = (options.encoding && options.encoding !== "buffer") ? options.encoding : null;
  const out = Buffer.from(res.stdout);
  return enc ? out.toString(enc) : out;
}

function spawnSync(command, args, options) {
  if (!Array.isArray(args)) {
    options = args;
    args = [];
  }
  options = options || {};
  const [cmd, argv, verbatim] = shellCommand(command, args, options.shell);
  const input = options.input ? (Buffer.isBuffer(options.input) ? options.input : Buffer.from(options.input)) : null;
  const stdio = normalizeStdio(options.stdio, true);
  if (Array.isArray(options.stdio)) {
    for (let fd = 3; fd < options.stdio.length; fd++) {
      const mode = options.stdio[fd];
      if (mode == null || mode === "ignore") stdio.push("ignore");
      else if (mode === "pipe" || mode === "overlapped") stdio.push("pipe");
      else throw new TypeError("spawnSync: unsupported extra stdio entry at fd " + fd);
    }
  }
  const env = envPairs(options.env ?? process.env);
  // Read outside the try block: what a getter of the caller throws is not a launch failure.
  const { cwd } = options;
  let res;
  try {
    res = __child.execSync(cmd, argv, input, cwd, stdio, env, verbatim);
  } catch (error) {
    // An error of the operating system is part of the result; anything else is a bad argument.
    const codes = __builtins.get("os").constants.errno;
    const code = Object.keys(codes).find((name) => codes[name] === -error.errno) ?? error.code;
    if (code === undefined) throw error;
    error.code = code;
    error.path = cmd;
    error.spawnargs = argv;
    error.syscall = "spawnSync " + cmd;
    return { error, pid: 0, status: null, signal: null, output: null, stdout: null, stderr: null };
  }
  return makeSyncResult(res, options.encoding);
}

function fork(modulePath, args, options) {
  if (!Array.isArray(args)) {
    options = args;
    args = [];
  }
  options = options || {};
  const mode = options.serialization ?? "json";
  if (mode !== "json" && mode !== "advanced") {
    throw new TypeError("serialization must be 'json' or 'advanced'");
  }
  const env = { ...process.env, ...(options.env || {}), LUMEN_FORK_IPC: mode === "advanced" ? "advanced" : "1" };
  const [, stdout, stderr] = normalizeStdio(options.stdio ?? (options.silent ? "pipe" : "inherit"));
  const child = spawn(process.execPath, [String(modulePath), ...(args || []).map(String)], {
    ...options,
    env,
    stdio: ["pipe", "pipe", stderr],
    _ipc: true,
  });
  // The transport needs a pipe for IPC even when the caller inherits stdout.
  // Only ordinary output reaches this stream after the frame decoder.
  if (stdout !== "pipe") {
    if (stdout === "inherit") child.stdout.on("data", chunk => process.stdout.write(chunk));
    else child.stdout.resume();
    child.stdout = child.stdio[1] = null;
  }
  return child;
}

// The child-side channel is installed by the process bootstrap in stdlib_extras.js.
function _forkChild() {}

__builtins.set("child_process", {
  spawn,
  exec,
  execFile,
  execFileSync,
  execSync,
  spawnSync,
  fork,
  _forkChild,
  ChildProcess,
});
