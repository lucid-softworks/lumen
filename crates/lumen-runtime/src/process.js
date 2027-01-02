(() => {
  const proc = globalThis.__proc;
  const readStdin = proc.readStdin;
  const rawExecve = proc.execve;
  const metrics = proc.metrics;
  const rss = proc.rss;
  delete globalThis.__proc;
  const process = globalThis.process;
  Object.defineProperty(process, Symbol.toStringTag, { value: "process", writable: true });
  process[Symbol.for("lumen.loopMetrics")] = proc.loopMetrics;

  // Wrap the populated snapshot so startup never writes inherited values back.
  const env = proc.envSnapshot();
  const envHandler = {
    set(target, key, value) {
      if (typeof key === "symbol") return Reflect.set(target, key, value);
      const text = String(value);
      if (!Reflect.set(target, key, text)) return false;
      proc.updateEnv(key, text);
      return true;
    },
    deleteProperty(target, key) {
      if (!Reflect.deleteProperty(target, key)) return false;
      if (typeof key === "string") proc.updateEnv(key);
      return true;
    },
  };
  process.env = new Proxy(env, proc.envIgnoresCase() ? ignoreNameCase(env, envHandler) : envHandler);

  // Windows finds a variable by any spelling of its name and keeps the first one.
  function ignoreNameCase(env, { set, deleteProperty }) {
    // The system maps one character to one character, so \u00df is not SS, and \u0131 is not I.
    const foldCharacter = (char) => {
      const upper = char.toUpperCase();
      return upper.length === 1 && (upper > "\x7f" || char <= "\x7f") ? upper : char;
    };
    const fold = (name) =>
      /[^\0-\x7f]/.test(name) ? name.split("").map(foldCharacter).join("") : name.toUpperCase();
    let spellings;
    const resolve = (key) => {
      if (typeof key === "symbol" || Object.hasOwn(env, key)) return key;
      // A parent can pass two spellings. Windows reads the first, so let it win.
      spellings ??= new Map(Object.keys(env).reverse().map((name) => [fold(name), name]));
      return spellings.get(fold(key)) ?? key;
    };
    const remember = (name) => {
      if (typeof name === "string") spellings?.set(fold(name), name);
      return true;
    };
    return {
      get: (target, key) => Reflect.get(target, resolve(key)),
      has: (target, key) => Reflect.has(target, resolve(key)),
      getOwnPropertyDescriptor: (target, key) =>
        Reflect.getOwnPropertyDescriptor(target, resolve(key)),
      defineProperty(target, key, descriptor) {
        const name = resolve(key);
        return Reflect.defineProperty(target, name, descriptor) && remember(name);
      },
      set(target, key, value) {
        const name = resolve(key);
        return set(target, name, value) && remember(name);
      },
      deleteProperty(target, key) {
        const name = resolve(key);
        if (!deleteProperty(target, name)) return false;
        if (typeof name === "string") spellings?.delete(fold(name));
        return true;
      },
    };
  }

  const makeStream = (writeFn, fd) => ({
    get bytesWritten() { return proc.bytesWritten(fd === 2); },
    // Output descriptors have no buffered input to return.
    read() { return null; },
    write(chunk, encoding, callback) {
      if (typeof encoding === "function") callback = encoding;
      const error = writeFn(chunk);
      if (typeof callback === "function") {
        process.nextTick(callback, error);
      }
      return error === null;
    },
    end(chunk) { if (chunk != null) writeFn(chunk); return this; },
    ...(proc.isTerminal(fd === 2) ? { isTTY: true } : {}),
    fd,
    columns: 80,
    rows: 24,
    cork() {},
    uncork() {},
  });
  Object.defineProperty(process, "stdout", { value: makeStream(proc.writeStdout, 1), enumerable: true, configurable: true });
  Object.defineProperty(process, "stderr", { value: makeStream(proc.writeStderr, 2), enumerable: true, configurable: true });
  Object.defineProperty(process, "_readStdin", { value: readStdin, configurable: true });
  Object.defineProperty(process, "_nativeRss", { value: rss, configurable: true });
  Object.defineProperty(process, "_nativeMetrics", { value: metrics, configurable: true });

  proc.onOutputError((toErr, error) => {
    const stream = toErr ? process.stderr : process.stdout;
    if (!stream.listenerCount?.("error")) return;
    stream.emit("error", error);
  });

  const raw = proc.hrtime;
  const hrtime = (prev) => {
    const t = raw();
    if (prev) {
      let s = t[0] - prev[0], n = t[1] - prev[1];
      if (n < 0) { s -= 1; n += 1e9; }
      return [s, n];
    }
    return t;
  };
  hrtime.bigint = () => { const t = raw(); return BigInt(t[0]) * 1000000000n + BigInt(t[1]); };
  process.hrtime = hrtime;

  // Seconds (fractional) since process start, from the same monotonic clock hrtime uses.
  process.uptime = () => { const t = raw(true); return t[0] + t[1] / 1e9; };

  // The Node.js version whose behavior Lumen follows. Packages choose their code by it.
  process.version = "v26.15.1";
  process.versions = { node: "26.15.1", lumen: proc.version(), v8: "0.0.0" };

  // Real OS-identity / control surface over the native ops. These need the (about-to-be-deleted)
  // `__proc` namespace, so they are wired here rather than in the lumen-node JS glue.
  process.chdir = proc.chdir;
  process.abort = proc.abort;
  process.umask = proc.umask;
  process.ppid = proc.getppid();
  process.execve = (file, args, env) => {
    if (typeof file !== "string") throw new TypeError('The "file" argument must be of type string');
    if (!Array.isArray(args)) throw new TypeError('The "args" argument must be an Array');
    if (env === null || typeof env !== "object" || Array.isArray(env)) throw new TypeError('The "env" argument must be an object');
    const argv = args.map(value => String(value));
    const entries = Object.keys(env).filter(key => env[key] !== undefined).map(key => `${key}=${String(env[key])}`);
    if ([file, ...argv, ...entries].some(value => value.includes("\0"))) throw new TypeError("execve arguments may not contain null bytes");
    return rawExecve(file, argv.join("\0"), entries.join("\0"));
  };
  // getuid/getgid/geteuid/getegid are POSIX-only; the ops return undefined off unix (where Node
  // omits these entirely). We keep them defined but honest — `undefined` when the OS can't answer.
  const uid = proc.getuid(), gid = proc.getgid();
  if (uid !== undefined) {
    process.getuid = proc.getuid;
    process.geteuid = proc.geteuid;
    process.getgid = proc.getgid;
    process.getegid = proc.getegid;
    process.setuid = proc.setuid;
    process.seteuid = proc.seteuid;
    process.setgid = proc.setgid;
    process.setegid = proc.setegid;
    process.getgroups = proc.getgroups;
    process.setgroups = groups => {
      if (!Array.isArray(groups)) throw new TypeError('The "groups" argument must be an Array');
      return proc.setgroups(groups.map(group => Number(group)).join(","));
    };
    process.initgroups = (user, extraGroup) => proc.initgroups(String(user), Number(extraGroup));
  }
  const rawKill = proc.kill;
  process.kill = (pid, sig) => {
    // An unusual pid must not turn into 0, which would signal the whole process group.
    if (pid != (pid | 0)) {
      throw Object.assign(new TypeError('The "pid" argument must be of type number'), {
        code: "ERR_INVALID_ARG_TYPE",
      });
    }
    const util = process.getBuiltinModule("util");
    if (sig !== (sig | 0)) {
      const { signals } = process.getBuiltinModule("os").constants;
      const name = sig || "SIGTERM";
      if (typeof name !== "string" || !Object.hasOwn(signals, name)) {
        const shown = typeof name === "string" ? name : util.inspect(name);
        throw Object.assign(new TypeError(`Unknown signal: ${shown}`), { code: "ERR_UNKNOWN_SIGNAL" });
      }
      sig = signals[name];
    }
    const errno = rawKill(pid | 0, sig);
    if (errno !== 0) throw util._errnoException(-errno, "kill");
    return true;
  };
})();
