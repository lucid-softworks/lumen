// node:worker_threads — REAL workers: one OS thread + one fresh engine realm per Worker, over the
// runtime's __worker/__wself ops (lumen-runtime/src/worker.rs). Messages cross the thread boundary
// as structured-clone wire bytes (__serializeForClone, lumen-web/src/js/serialize.js).
//
// Real: new Worker(filename | URL | source-with-{eval:true}) with workerData/argv/env options,
// postMessage both ways, 'online'/'message'/'messageerror'/'error'/'exit', terminate() (resolves
// with the exit code), worker.ref()/unref(), threadId, parentPort (postMessage/'message'/ref/
// unref/close with Node's keep-alive-while-listening semantics), isMainThread, workerData,
// get/setEnvironmentData (snapshot inherited by new workers), receiveMessageOnPort, and the
// MessageChannel/MessagePort pair with cross-thread transfers. process.exit(code) in a worker stops only that
// worker; an uncaught exception emits 'error' on the parent and exits the worker with code 1.
//
// Honest throws (semantics lumen cannot honor): SHARE_ENV (realms snapshot the env; there is no
// shared store), non-port transfers, the stdin/stdout/stderr capture options (workers share the process stdio),
// moveMessagePortToContext, postMessageToThread. BroadcastChannel uses the runtime worker registry.
{
  const EventEmitter = __builtins.get("events");
  const pathMod = __builtins.get("path");
  const registerMessageEmptyHook = globalThis.__lumenRegisterMessageEmptyHook;
  delete globalThis.__lumenRegisterMessageEmptyHook;

  const SHARE_ENV = Symbol.for("nodejs.worker_threads.SHARE_ENV");
  const environmentData = new Map();

  const ser = (v) => globalThis.__serializeForClone(v);

  // The runtime's worker extension installs after this glue and stashes its ops in a hidden
  // global (see WORKER_JS in lumen-runtime/src/worker.rs); grab them lazily on first use.
  let workerOps = null;
  function getWorkerOps() {
    if (workerOps === null) workerOps = globalThis.__lumenWorkerOps ?? null;
    if (workerOps === null) {
      throw new Error("worker_threads Worker requires the lumen runtime (worker ops not installed)");
    }
    return workerOps;
  }

  // Each Worker has a private duplex wire. Frame [0, value] carries a
  // worker message, [id, value] a port message and [id] a port close.
  // Allocate odd ids in the parent and even ids in the worker so both
  // sides can transfer ports concurrently without negotiating ids.
  class PortTransport {
    #routes = new Map();
    #next;
    #send;
    constructor(send, firstId) {
      this.#send = send;
      this.#next = firstId;
    }

    prepare(value, transfer) {
      const list = Array.isArray(transfer) ? transfer : transfer?.transfer ?? [];
      const ports = new Map();
      for (const port of list) {
        if (!(port instanceof globalThis.MessagePort) || port._closed || ports.has(port)) {
          throw new DOMException("Invalid or duplicate port in transfer list", "DataCloneError");
        }
        ports.set(port, this.#next);
        this.#next += 2;
      }
      // A getter or an uncloneable field can fail serialization. Leave all
      // endpoints attached until the complete payload has been accepted.
      const bytes = globalThis.__serializeForClone(value, ports);
      for (const port of ports.keys()) {
        if (port._closed) throw new DOMException("Port already detached", "DataCloneError");
      }
      const commit = () => {
        for (const [port, id] of ports) {
          const peer = port._other;
          port._other = null;
          port.close();
          const route = this.#link(id, peer);
          port._queue.length = 0;
          if (!peer) route._otherClosed();
        }
      };
      return { bytes, commit };
    }

    post(value, transfer, id = 0) {
      const frame = this.prepare([id, value], transfer);
      this.#send(frame.bytes);
      frame.commit();
    }

    // Replace the endpoint on the other side of a local channel with a
    // forwarding endpoint. The retained port keeps its normal queue, event
    // listeners, synchronous reads and ref/unref behavior.
    #link(id, peer) {
      const route = {
        _other: peer,
        _post: (value, transfer) => this.post(value, transfer, id),
        _enqueue: data => this.#send(ser([id, data])),
        _otherClosed: () => {
          if (this.#routes.delete(id)) this.#send(ser([id]));
        },
      };
      if (peer) peer._other = route;
      this.#routes.set(id, route);
      return route;
    }

    decode(bytes) {
      return globalThis.__deserializeClone(bytes, id => {
        const { port1 } = new MessageChannel();
        this.#link(id, port1);
        return port1;
      });
    }

    receive(bytes) {
      const frame = this.decode(bytes);
      const id = frame[0];
      if (id === 0) return frame;
      const peer = this.#routes.get(id)?._other;
      if (frame.length === 1) this.#disconnect(id);
      else if (peer) peer._enqueue(frame[1]);
    }

    #disconnect(id) {
      const peer = this.#routes.get(id)?._other;
      this.#routes.delete(id);
      if (peer) {
        peer._other = null;
        peer._otherClosed();
      }
    }

    close() {
      for (const id of this.#routes.keys()) this.#disconnect(id);
    }
  }

  // Worker-side uncaught errors travel as "Name: message" text; rebuild a matching Error here.
  function reviveError(text) {
    const m = /^([A-Za-z][A-Za-z0-9_$]*(?:Error|Exception)): ([\s\S]*)$/.exec(String(text));
    const Ctor = m && typeof globalThis[m[1]] === "function" ? globalThis[m[1]] : Error;
    return m ? new Ctor(m[2]) : new Error(String(text));
  }

  // Build the call tree in the parent. Each row is a delta (microseconds or
  // shallow object bytes) followed by a root-to-leaf stack from the worker.
  function encodeProfile(heap, [elapsed, rows]) {
    const nodes = [];
    const edges = new Map();
    const samples = [];
    const timeDeltas = [];
    function node(functionName) {
      const callFrame = {functionName, scriptId: "0", url: "", lineNumber: -1, columnNumber: -1};
      const entry = {id: nodes.length + 1, callFrame, children: []};
      if (heap) entry.selfSize = 0;
      else entry.hitCount = 0;
      nodes.push(entry);
      edges.set(entry, new Map());
      return entry;
    }
    const head = node("(root)");
    for (const [delta, stack] of rows) {
      let current = head;
      for (const name of stack) {
        const children = edges.get(current);
        if (!children.has(name)) {
          const child = node(name);
          children.set(name, child);
          current.children.push(heap ? child : child.id);
        }
        current = children.get(name);
      }
      if (heap) {
        current.selfSize += delta;
        samples.push({size: delta, nodeId: current.id, ordinal: samples.length + 1});
      } else {
        current.hitCount++;
        samples.push(current.id);
        timeDeltas.push(delta);
      }
    }
    return JSON.stringify(heap ? {head, samples} : {nodes, startTime: 0, endTime: elapsed, samples, timeDeltas});
  }

  function profileError(code, message) {
    return Object.assign(new Error(message), {code});
  }

  async function startProfile(id, heap, options = {}) {
    if (!options || typeof options !== "object" || Array.isArray(options)) throw new TypeError("Expected profile options");
    if (heap && (options.forceGC || options.includeObjectsCollectedByMajorGC || options.includeObjectsCollectedByMinorGC)) {
      throw new Error("Worker heap profiles do not support GC controls in Lumen");
    }
    const interval = options.sampleInterval ?? (heap ? 524288 : 0);
    const depth = heap ? options.stackDepth ?? 16 : 128;
    if (!Number.isSafeInteger(interval) || interval < 0) throw new RangeError("Invalid sampleInterval");
    if (!Number.isSafeInteger(depth) || depth < 1 || depth > 256) throw new RangeError("Invalid stackDepth");
    const ops = getWorkerOps();
    const token = ops.startProfile(id, heap, heap ? interval : (interval || 1) * 1000, depth);
    const stopped = () => profileError("ERR_WORKER_NOT_RUNNING", "Worker is not running");
    if (token === undefined) throw stopped();
    if (token === null) throw profileError("ERR_HEAP_PROFILE_HAVE_BEEN_STARTED", "Heap profile already active");
    let result;
    const stop = async () => {
      if (result === undefined) {
        const rows = ops.stopProfile(id, token);
        if (rows === undefined) throw stopped();
        result = encodeProfile(heap, rows);
      }
      return result;
    };
    return {stop, async [Symbol.asyncDispose]() { await stop(); }};
  }

  class Worker extends EventEmitter {
    #id;
    #transport;
    #exited = false;
    #referenced = true;
    #exitCode = null;
    #exitResolvers = [];
    constructor(filename, options = {}) {
      super();
      options = options && typeof options === "object" ? options : {};
      const ops = getWorkerOps();
      for (const opt of ["stdin", "stdout", "stderr"]) {
        if (options[opt]) {
          throw new Error(`worker_threads option '${opt}' is not supported in lumen (workers share the process stdio)`);
        }
      }
      if (options.env === SHARE_ENV) {
        throw new Error("worker_threads SHARE_ENV is not supported in lumen (realms snapshot the environment)");
      }
      let entry;
      let isModule = false;
      if (options.eval) {
        entry = String(filename);
      } else {
        let p = filename;
        if (typeof URL === "function" && p instanceof URL) p = p.href;
        p = String(p);
        if (p.startsWith("file://")) {
          // Refuse encoded separators before the single decode, as fileURLToPath does.
          // On Windows an encoded backslash is a separator too.
          const encodedSep = pathMod.sep === "\\" ? /%2f|%5c/i : /%2f/i;
          if (encodedSep.test(p.slice(7))) {
            const e = new TypeError("File URL path must not include encoded / characters");
            e.code = "ERR_INVALID_FILE_URL_PATH";
            throw e;
          }
          p = decodeURIComponent(p.slice(7));
          // Windows: "file:///C:/x" leaves "/C:/x"; drop the leading slash so win32Root sees a drive.
          if (pathMod.sep === "\\" && /^\/[A-Za-z]:/.test(p)) p = p.slice(1);
        }
        const relative = p.startsWith("./") || p.startsWith("../") ||
          (pathMod.sep === "\\" && (p.startsWith(".\\") || p.startsWith("..\\")));
        if (!relative && !pathMod.isAbsolute(p)) {
          throw new TypeError(
            "The worker script or module filename must be an absolute path or a relative path " +
              `starting with './' or '../'. Received ${JSON.stringify(p)}`,
          );
        }
        p = pathMod.resolve(p);
        isModule = p.endsWith(".mjs");
        entry = p;
      }
      // Snapshot the environment (Node copies the parent's process.env unless overridden).
      const envSrc = options.env == null ? process.env : options.env;
      if (typeof envSrc !== "object") throw new TypeError("options.env must be an object");
      const env = {};
      for (const k of Object.keys(envSrc)) {
        const v = envSrc[k];
        if (v !== undefined) env[k] = String(v);
      }
      if (options.execArgv !== undefined && (!Array.isArray(options.execArgv) ||
          options.execArgv.some(arg => typeof arg !== "string"))) {
        throw new TypeError("execArgv must be an array of strings");
      }
      const argv = Array.isArray(options.argv) ? options.argv.map(String) : [];
      // One structured-clone payload carries everything the worker realm needs at boot; a
      // DataCloneError from workerData surfaces to the caller, like Node.
      this.#transport = new PortTransport(bytes => ops.post(this.#id, bytes), 1);
      const init = this.#transport.prepare({
        workerData: options.workerData,
        execArgv: options.execArgv === undefined ? process.execArgv : options.execArgv,
        argv,
        env,
        envData: environmentData,
        entry: options.eval ? "[worker eval]" : entry,
      }, options.transferList);
      const res = ops.spawn(entry, isModule, (kind, a) => this.#onEvent(kind, a), {
        node: true,
        eval: !!options.eval,
        init: init.bytes,
      });
      this.#id = res.id;
      init.commit();
      // An unreferenced worker can acquire a separate message-port reference.
      // A once listener removes itself just before delivering the last message.
      this.on("newListener", event => {
        if (event === "message" && !this.#referenced && !this.#exited) ops.setRef(this.#id, true);
      });
      this.on("removeListener", event => {
        if (event === "message" && !this.#referenced && this.listenerCount(event) === 0) ops.setRef(this.#id, false);
      });
      this.threadId = res.threadId;
      this.resourceLimits = {};
      this.performance = { eventLoopUtilization: () => ({ idle: 0, active: 0, utilization: 0 }) };
      // stdio capture is unsupported (the options throw above); worker console output goes
      // straight to the shared process streams.
      this.stdin = null;
      this.stdout = null;
      this.stderr = null;
    }
    #onEvent(kind, a) {
      if (kind === "online") {
        this.emit("online");
      } else if (kind === "message") {
        let data;
        try {
          const frame = this.#transport.receive(a);
          if (!frame) return;
          data = frame[1];
        } catch (e) {
          this.emit("messageerror", e);
          return;
        }
        this.emit("message", data);
      } else if (kind === "error") {
        this.emit("error", reviveError(a));
      } else if (kind === "exit") {
        this.#exited = true;
        this.#transport.close();
        this.#exitCode = a;
        for (const resolve of this.#exitResolvers.splice(0)) resolve(a);
        this.emit("exit", a);
      }
    }
    postMessage(value, transferList) {
      if (!this.#exited) this.#transport.post(value, transferList);
    }
    terminate(callback) {
      // Legacy callback form, still honored by Node alongside the promise.
      if (typeof callback === "function") this.once("exit", (code) => callback(null, code));
      if (this.#exited) return Promise.resolve(this.#exitCode);
      getWorkerOps().terminate(this.#id);
      return new Promise((resolve) => this.#exitResolvers.push(resolve));
    }
    ref() {
      this.#referenced = true;
      getWorkerOps().setRef(this.#id, true);
      return this;
    }
    unref() {
      this.#referenced = false;
      getWorkerOps().setRef(this.#id, false);
      return this;
    }
    startCpuProfile(options) {
      return startProfile(this.#id, false, options);
    }
    startHeapProfile(options) {
      return startProfile(this.#id, true, options);
    }
    getHeapSnapshot() {
      return Promise.reject(new Error("worker.getHeapSnapshot is not supported in lumen"));
    }
    getHeapStatistics() {
      return Promise.reject(new Error("worker.getHeapStatistics is not supported in lumen"));
    }
  }

  // Node ports share the web queue, but message listeners control both
  // delivery and event-loop liveness. Keep raw EventTarget listeners intact.
  const referencedPorts = new Set();
  function unrefPort(port) {
    if (referencedPorts.delete(port) && !referencedPorts.size) __node.setPortRef(false);
  }
  function stopAndUnrefPort(port) {
    port._started = false;
    port.unref();
  }
  // Use the EventTarget list as the source of truth, including removals
  // during dispatch. Node adapters share identity with the original callback.
  const originalListener = new WeakMap();
  function portListener(port, type, fn, capture = false) {
    if (fn == null) return undefined;
    return port._listeners.get(type)?.find(({ callback, capture: registeredCapture }) =>
      registeredCapture === capture && (callback === fn || originalListener.get(callback) === fn)
    );
  }
  function validatePortListener(fn) {
    if (fn != null && typeof fn !== "function" && typeof fn !== "object") {
      throw Object.assign(new TypeError("listener must be an EventListener"), {
        code: "ERR_INVALID_ARG_TYPE",
      });
    }
    // Node validates listener objects before mutating the list. A getter
    // may throw, while a missing or non-callable handleEvent is allowed.
    if (fn != null && typeof fn === "object") void fn.handleEvent;
  }
  function addPortListener(port, type, fn, once) {
    validatePortListener(fn);
    if (fn == null) {
      process.emitWarning(
        "addEventListener called with " + fn + " which has no effect.",
        "AddEventListenerArgumentTypeWarning",
      );
      return port;
    }
    if (portListener(port, type, fn)) return port;
    const wrapped = event => {
      if (once) port.removeEventListener(type, wrapped);
      const data = type === "message" ? event.data : event;
      if (typeof fn === "function") {
        fn.call(port, data);
      } else {
        // EventListener objects resolve handleEvent at dispatch time and
        // receive the same raw message value as a function listener.
        if (typeof fn.handleEvent === "function") fn.handleEvent(data);
      }
    };
    originalListener.set(wrapped, fn);
    port.addEventListener(type, wrapped);
    return port;
  }

  // The worker channel has a native transport and EventEmitter listeners.
  // Brand the actual endpoint independently of the mutable module exports.
  let workerEndpoint = null;
  class MessagePort extends (globalThis.MessagePort ?? Object) {
    static [Symbol.hasInstance](value) {
      if (this === MessagePort && workerEndpoint !== null && value === workerEndpoint) return true;
      return Function.prototype[Symbol.hasInstance].call(this, value);
    }
    ref() {
      if (!this._closed && !referencedPorts.has(this)) {
        referencedPorts.add(this);
        if (referencedPorts.size === 1) __node.setPortRef(true);
      }
      return this;
    }
    unref() {
      unrefPort(this);
      return this;
    }
    hasRef() { return referencedPorts.has(this); }
    close() {
      this.unref();
      super.close();
    }
    dispatchEvent(event) {
      if (event.type === "close" && this._closed) this.unref();
      return super.dispatchEvent(event);
    }
    _dispatch(data) {
      super._dispatch(data, /* snapshotListeners */ true);
    }
    start() {
      // Clearing onmessage also invokes start() in the web IDL setter.
      if (this._listeners.get("message")?.length) super.start();
    }
    addEventListener(type, fn, options) {
      // Node flattens the options in this order before inspecting handleEvent.
      // Forward only the normalized values so user getters are not read again.
      const opts = typeof options === "boolean" ? undefined : options;
      const once = !!opts?.once;
      const capture = options === true || !!opts?.capture;
      void opts?.passive;
      const signal = opts?.signal;
      if (signal) {
        if (signal.aborted) return;
        // Even duplicate registrations install an abort hook in Node.
        // Resolve the current adapter by original callback at abort time.
        signal.addEventListener("abort", () => {
          this.removeEventListener(type, fn, capture);
        }, { once: true });
      }
      validatePortListener(fn);
      const first = !this._listeners.get("message")?.length;
      if (portListener(this, type, fn, capture)) return;
      super.addEventListener(type, fn, { capture, once });
      if (first && this._listeners.get("message")?.length) {
        this.ref();
        this.start();
      }
    }
    removeEventListener(type, fn, options) {
      validatePortListener(fn);
      if (fn == null) return;
      const capture = options === true || !!options?.capture;
      if (!capture) fn = portListener(this, type, fn)?.callback ?? fn;
      super.removeEventListener(type, fn, capture);
    }
    on(type, fn) {
      return addPortListener(this, type, fn, false);
    }
    once(type, fn) {
      return addPortListener(this, type, fn, true);
    }
    off(type, fn) {
      if (fn == null) return this;
      this.removeEventListener(type, fn);
      return this;
    }
  }
  Object.defineProperties(MessagePort.prototype, {
    addListener: { value: MessagePort.prototype.on, writable: true, configurable: true },
    removeListener: { value: MessagePort.prototype.off, writable: true, configurable: true },
  });
  class MessageChannel extends (globalThis.MessageChannel ?? Object) {
    constructor() {
      super();
      const { port1, port2 } = this;
      Object.setPrototypeOf(port1, MessagePort.prototype);
      Object.setPrototypeOf(port2, MessagePort.prototype);
      registerMessageEmptyHook?.(port1, () => stopAndUnrefPort(port1));
      registerMessageEmptyHook?.(port2, () => stopAndUnrefPort(port2));
    }
  }

  // Real for the same-realm MessageChannel ports (messages queue on the receiving port until it
  // starts): a queued message pops synchronously, exactly Node's contract.
  const schedulePortClose = globalThis.setTimeout;
  function receiveMessageOnPort(port) {
    if (!port || typeof port !== "object" || !Array.isArray(port._queue)) {
      throw new TypeError("receiveMessageOnPort expects a MessagePort");
    }
    if (port._queue.length === 0) return undefined;
    const message = port._queue.shift().data;
    // The other port is closed and this was the last message it had sent.
    if (port._closing && port._queue.length === 0) schedulePortClose(() => port._otherClosed(), 0);
    return { message };
  }

  const notSupported = (name) =>
    function () {
      throw new Error(`worker_threads ${name} is not supported in lumen`);
    };

  const wt = {
    isMainThread: true,
    isInternalThread: false,
    threadId: 0,
    parentPort: null,
    workerData: undefined,
    SHARE_ENV,
    resourceLimits: {},
    Worker,
    MessageChannel,
    MessagePort,
    BroadcastChannel: globalThis.BroadcastChannel,
    markAsUntransferable: () => {},
    isMarkedAsUntransferable: () => false,
    markAsUncloneable: () => {},
    moveMessagePortToContext: notSupported("moveMessagePortToContext"),
    postMessageToThread: notSupported("postMessageToThread"),
    receiveMessageOnPort,
    setEnvironmentData: (key, value) => {
      if (value === undefined) environmentData.delete(key);
      else environmentData.set(key, value);
    },
    getEnvironmentData: (key) => environmentData.get(key),
  };

  // The worker-realm bootstrap. NODE_WORKER_SCOPE_JS (lumen-runtime/src/worker.rs) calls this in
  // each node worker realm BEFORE the worker entry runs: it flips this module to worker-side
  // state (parentPort/workerData/threadId), patches process (argv/env/exit), wires uncaught-error
  // fatality, and returns the message-inbox dispatcher.
  Object.defineProperty(globalThis, "__lumenInitWorkerThread", {
    configurable: true,
    enumerable: false,
    writable: false,
    value: function __lumenInitWorkerThread(wself, threadId, initBytes) {
      const transport = new PortTransport(bytes => wself.post(bytes), 2);
      let init = {};
      try {
        if (initBytes) init = transport.decode(initBytes) || {};
      } catch {
        init = {};
      }

      wt.isMainThread = false;
      wt.threadId = typeof threadId === "number" ? threadId : -1;
      wt.workerData = init.workerData;
      if (init.envData instanceof Map) {
        for (const [k, v] of init.envData) environmentData.set(k, v);
      }
      if (init.env && typeof init.env === "object") process.env = init.env;
      process.execArgv = init.execArgv;
      setWorkerConditions(process.execArgv);
      process.argv = [
        process.execPath,
        init.entry ?? "[worker]",
        ...(Array.isArray(init.argv) ? init.argv : []),
      ];
      // Tell the cluster glue this realm is a worker *thread*, never a cluster worker's main
      // realm — it must not adopt the process's cluster IPC channel (see cluster.js).
      Object.defineProperty(globalThis, "__lumenWorkerThreadRealm", {
        configurable: true, enumerable: false, writable: false, value: true,
      });
      // process.exit in a worker stops this thread's loop, never the whole process. Cooperative:
      // the current synchronous JS runs to its end first (documented in worker.rs).
      const exitWorker = (code) => {
        const n = code == null ? (process.exitCode ?? 0) : Number(code);
        wself.exit(Number.isFinite(n) ? Math.trunc(n) : 0);
      };
      Object.defineProperty(process, "exit", {
        value: exitWorker, enumerable: true, configurable: true, writable: true,
      });
      process.reallyExit = exitWorker;

      class ParentPort extends EventEmitter {
        #closed = false;
        constructor() {
          super();
          // Node's port-ref semantics: the port keeps the worker alive only while a 'message'
          // listener is attached.
          this.on("newListener", (ev) => {
            if (ev === "message" && !this.#closed) wself.setRef(true);
          });
          this.on("removeListener", (ev) => {
            if (ev === "message" && this.listenerCount("message") === 0) wself.setRef(false);
          });
        }
        postMessage(value, transferList) {
          if (!this.#closed) transport.post(value, transferList);
        }
        // Node's MessagePort is also an EventTarget; alias the listener API.
        addEventListener(type, fn) {
          this.on(type, fn);
        }
        removeEventListener(type, fn) {
          this.off(type, fn);
        }
        start() {}
        ref() {
          wself.setRef(true);
          return this;
        }
        unref() {
          wself.setRef(false);
          return this;
        }
        close() {
          this.#closed = true;
          wself.setRef(false);
        }
      }
      const parentPort = new ParentPort();
      workerEndpoint = parentPort;
      wt.parentPort = parentPort;

      // Node kills a worker on an uncaught exception or unhandled rejection: the parent Worker
      // gets 'error', then 'exit' with code 1.
      const reportFatal = (err) => {
        let text;
        try {
          text =
            err instanceof Error
              ? `${err.name}: ${err.message}`
              : String(err).replace(/^Uncaught /, "");
        } catch {
          text = "Error: uncaught";
        }
        try {
          wself.report(text);
        } catch {}
        wself.exit(1);
      };
      globalThis.onerror = (message, _file, _line, _col, error) => {
        reportFatal(error !== undefined ? error : message);
        return true;
      };
      globalThis.onunhandledrejection = (event) => {
        event.preventDefault();
        reportFatal(event.reason);
      };

      return (bytes) => {
        if (bytes === false) return; // channel-closed sentinel (terminate)
        let data;
        try {
          const frame = transport.receive(bytes);
          if (!frame) return;
          data = frame[1];
        } catch (e) {
          parentPort.emit("messageerror", e);
          return;
        }
        parentPort.emit("message", data);
      };
    },
  });

  __builtins.set("worker_threads", wt);
}
