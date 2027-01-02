// Async stores use the engine's opaque context. Resource IDs and lifecycle observation are
// separate, so enabling AsyncLocalStorage does not enable promise hooks or disable fast paths.
const __asyncContext = (() => {
  const ops = globalThis.__asyncContextOps;
  delete globalThis.__asyncContextOps;

  const hooks = new Set();
  const hookCallbacks = new WeakMap();
  const promiseHooks = new Set();
  const pendingDestroy = [];
  const trackedDestroy = new Set();
  const stack = [];
  const promiseFrames = [];
  let activeDepth = 0;
  let nextId = 1;
  let current = { id: 1, trigger: 0, resource: {}, job: 0, host: true };
  let deliveringDestroy = false;
  let pendingHookUpdate = false;
  // Node snapshots active hooks for the whole nested dispatch. enable()/disable()
  // during a callback mutate a copy that is restored only when the outermost emit ends.
  let hookDispatchDepth = 0;
  let pendingHooks = null;
  let domainErrorHandler;
  let resourceBefore;
  let resourceAfter;
  // Host tasks always manage their own destruction. Keep allocating real
  // resources and IDs even when nobody subscribes to lifecycle events.
  const hostOptions = { __proto__: null, requireManualDestroy: true };
  let hooksEverEnabled = false;
  const managedResourceKey = Symbol("managedResource");
  const hostRunKey = Symbol("hostRun");

  function executionInfo() {
    const job = ops.currentJob();
    return job !== 0 && current.job !== job
      ? { id: 0, trigger: 0, resource: undefined }
      : current;
  }

  function argumentError(name, expected) {
    const error = new TypeError(`The "${name}" argument must be ${expected}`);
    error.code = "ERR_INVALID_ARG_TYPE";
    return error;
  }

  function checkFunction(callback, name = "fn") {
    if (typeof callback !== "function") throw argumentError(name, "of type function");
  }

  function fatalHook(error) {
    let message = "Error: async hook threw an unprintable value";
    try {
      const stack = error?.stack;
      message = typeof stack === "string" ? stack : "Error: " + String(error);
    } catch {
      // Getters and coercion methods on a thrown value can throw again.
    }
    try {
      process.stderr.write(message + "\n");
    } finally {
      process.exit(1);
    }
  }

  function mutableHooks() {
    if (hookDispatchDepth === 0) return hooks;
    if (pendingHooks === null) pendingHooks = new Set(hooks);
    return pendingHooks;
  }

  function applyPendingHooks() {
    if (hookDispatchDepth !== 0 || pendingHooks === null) return;
    hooks.clear();
    for (const hook of pendingHooks) hooks.add(hook);
    pendingHooks = null;
    ops.setLifecycleObserving(hooks.size !== 0);
    updatePromiseHooks();
  }

  function emit(name, ...args) {
    dispatchHook(false, name, args);
  }

  function emitPromiseEvent(name, ...args) {
    dispatchHook(true, name, args);
  }

  function dispatchHook(promiseEvent, name, args) {
    if (hooks.size === 0) return;
    hookDispatchDepth++;
    try {
      for (const hook of Array.from(hooks)) {
        const captured = hookCallbacks.get(hook);
        if (promiseEvent && captured.noPromise) continue;
        const callback = captured[name];
        if (callback) {
          try {
            Reflect.apply(callback, hook, args);
          } catch (error) {
            fatalHook(error);
          }
        }
      }
    } finally {
      hookDispatchDepth--;
      applyPendingHooks();
    }
  }

  function emitPromise(name, ...args) {
    if (promiseHooks.size === 0) return;
    // Let all subscribers finish before reporting their exceptions within this operation.
    let errors;
    let errorCount = 0;
    for (const hook of Array.from(promiseHooks)) {
      const callback = hook[name];
      if (callback) {
        try {
          Reflect.apply(callback, undefined, args);
        } catch (error) {
          (errors ??= { __proto__: null })[errorCount++] = error;
        }
      }
    }
    for (let i = 0; i < errorCount; i++) ops.reportPromiseHookError(errors[i]);
  }

  function hasDestroyHook() {
    for (const hook of hooks) {
      if (hookCallbacks.get(hook).destroy) return true;
    }
    return false;
  }

  function hasInitHook() {
    for (const hook of hooks) {
      if (hookCallbacks.get(hook).init) return true;
    }
    return false;
  }

  function promiseInfo(promise, parent, emitInit) {
    let info = ops.promiseData(promise);
    if (info === undefined) {
      // Promises created before hooks were enabled still receive an async id so later
      // children can use it as triggerAsyncId, but Node does not emit init for them.
      const parentInfo = parent === undefined ? undefined : promiseInfo(parent, undefined, false);
      info = { id: ++nextId, trigger: parentInfo ? parentInfo.id : executionInfo().id };
      ops.setPromiseData(promise, info);
      if (hasDestroyHook()) {
        trackedDestroy.add(info.id);
        // Both resource kinds share a destruction queue. Async IDs are positive.
        ops.trackPromise(promise, -info.id);
      }
      if (emitInit) emitPromiseEvent("init", info.id, "PROMISE", info.trigger, promise);
    }
    return info;
  }

  const engineHooks = {
    init(promise, parent) {
      if (hooks.size) promiseInfo(promise, parent, true);
      emitPromise("init", promise, parent);
    },
    before(promise) {
      activeDepth++;
      const observing = hooks.size !== 0;
      const frame = { pushed: false };
      promiseFrames.push(frame);
      if (observing) {
        const info = promiseInfo(promise, undefined, false);
        stack.push(current);
        current = { id: info.id, trigger: info.trigger, resource: promise, job: ops.currentJob(), host: true };
        frame.pushed = true;
        emitPromiseEvent("before", current.id);
      }
      emitPromise("before", promise);
    },
    after(promise) {
      const frame = promiseFrames[promiseFrames.length - 1];
      try {
        emitPromise("after", promise);
        // Node emits after even when hooks were enabled during the current promise callback.
        if (hooks.size) emitPromiseEvent("after", promiseInfo(promise, undefined, false).id);
      } finally {
        if (frame) {
          const popped = promiseFrames.pop();
          if (popped.pushed) current = stack.pop();
          activeDepth--;
        }
        if (pendingHookUpdate && activeDepth === 0) updatePromiseHooks();
      }
    },
    settled(promise) {
      if (hooks.size) emitPromiseEvent("promiseResolve", promiseInfo(promise, undefined, false).id);
      emitPromise("settled", promise);
    },
  };

  function updatePromiseHooks() {
    if (hooks.size || promiseHooks.size) hooksEverEnabled = true;
    // Keep the matching after hook installed until an executing resource has unwound.
    if (activeDepth !== 0) {
      pendingHookUpdate = true;
      return;
    }
    pendingHookUpdate = false;
    ops.setPromiseHooks(hooks.size || promiseHooks.size ? engineHooks : {});
  }

  function createHook(callbacks) {
    if (callbacks === undefined || callbacks === null) {
      throw new TypeError("Cannot destructure property 'init' of '" + callbacks + "' as it is " + callbacks + ".");
    }
    const captured = { __proto__: null };
    for (const name of ["init", "before", "after", "destroy", "promiseResolve"]) {
      const callback = callbacks[name];
      if (callback !== undefined) {
        if (typeof callback !== "function") {
          const error = new TypeError(`hook.${name} must be a function`);
          error.code = "ERR_ASYNC_CALLBACK";
          throw error;
        }
        captured[name] = callback;
      }
    }
    const trackPromises = callbacks.trackPromises;
    if (trackPromises !== undefined && typeof trackPromises !== "boolean") {
      throw argumentError("trackPromises", "of type boolean");
    }
    if (trackPromises === false) {
      if (captured.promiseResolve) {
        const error = new TypeError(
          "The argument 'trackPromises' must not be false when promiseResolve is enabled. Received false",
        );
        error.code = "ERR_INVALID_ARG_VALUE";
        throw error;
      }
      captured.noPromise = true;
    }
    const result = {
      enable() {
        mutableHooks().add(result);
        if (hookDispatchDepth === 0) {
          ops.setLifecycleObserving(hooks.size !== 0);
          updatePromiseHooks();
        }
        return result;
      },
      disable() {
        mutableHooks().delete(result);
        if (hookDispatchDepth === 0) {
          ops.setLifecycleObserving(hooks.size !== 0);
          updatePromiseHooks();
        }
        return result;
      },
    };
    hookCallbacks.set(result, captured);
    return result;
  }

  function checkPromiseHook(callback, name) {
    if (typeof callback !== "function" || Object.prototype.toString.call(callback) === "[object AsyncFunction]") {
      throw argumentError(name, "of type function");
    }
  }

  function registerPromiseHook(name, callback) {
    checkPromiseHook(callback, name + "Hook");
    const hook = { __proto__: null };
    hook[name] = callback;
    promiseHooks.add(hook);
    updatePromiseHooks();
    return () => {
      promiseHooks.delete(hook);
      updatePromiseHooks();
    };
  }

  const v8PromiseHooks = {
    createHook(callbacks = {}) {
      const stops = [];
      if (callbacks.init) stops.push(registerPromiseHook("init", callbacks.init));
      if (callbacks.before) stops.push(registerPromiseHook("before", callbacks.before));
      if (callbacks.after) stops.push(registerPromiseHook("after", callbacks.after));
      if (callbacks.settled) stops.push(registerPromiseHook("settled", callbacks.settled));
      return () => {
        for (const stop of stops) stop();
      };
    },
    onInit(init) {
      return registerPromiseHook("init", init);
    },
    onBefore(before) {
      return registerPromiseHook("before", before);
    },
    onAfter(after) {
      return registerPromiseHook("after", after);
    },
    onSettled(settled) {
      return registerPromiseHook("settled", settled);
    },
  };

  function queueDestroy(id) {
    trackedDestroy.delete(id);
    // Node queues explicit destruction only while destroy hooks are active.
    if (hasDestroyHook()) pendingDestroy.push(id);
  }

  function checkpoint() {
    // A disabled observer can leave work queued. Only skip the checkpoint
    // before the first observer, when neither destruction nor errors can exist.
    if (!hooksEverEnabled || deliveringDestroy) return;
    deliveringDestroy = true;
    try {
      for (const token of ops.takeDestroyed()) {
        const promise = token < 0;
        const id = promise ? -token : token;
        if (trackedDestroy.delete(id)) dispatchHook(promise, "destroy", [id]);
      }
      while (pendingDestroy.length) {
        const batch = pendingDestroy.splice(0);
        for (const id of batch) {
          trackedDestroy.delete(id);
          emit("destroy", id);
        }
      }
      for (const error of ops.takeErrors()) {
        ops.queueMicrotask(() => { throw error; });
      }
    } finally {
      deliveringDestroy = false;
    }
  }

  function restoreResource() {
    current = stack.pop();
    activeDepth--;
    if (pendingHookUpdate && activeDepth === 0) updatePromiseHooks();
  }

  class AsyncResource {
    #context;
    #info;

    constructor(type, options = {}) {
      if (options === hostOptions && hooks.size === 0) {
        const trigger = executionInfo().id;
        this.#context = ops.capture();
        this.#info = { id: ++nextId, trigger, resource: this };
        return;
      }
      if (typeof type !== "string") throw argumentError("type", "of type string");
      if (type.length === 0 && hasInitHook()) {
        const error = new TypeError("The type must not be an empty string");
        error.code = "ERR_ASYNC_TYPE";
        throw error;
      }
      if (typeof options === "number") options = { triggerAsyncId: options };
      if (options === null || typeof options !== "object") {
        throw argumentError("options", "of type object");
      }
      const trigger = options.triggerAsyncId === undefined ? executionInfo().id : options.triggerAsyncId;
      if (!Number.isSafeInteger(trigger) || trigger < -1) {
        const error = new RangeError("Invalid triggerAsyncId");
        error.code = "ERR_INVALID_ASYNC_ID";
        throw error;
      }
      const managed = options[managedResourceKey];
      const resource = managed ? managed.resource : this;
      this.#context = ops.capture();
      this.#info = { id: ++nextId, trigger, resource };
      if (hasDestroyHook() && !options.requireManualDestroy) {
        trackedDestroy.add(this.#info.id);
        ops.trackResource(this, this.#info.id);
      }
      // Register host state before exposing the handle to reentrant init hooks.
      if (managed) managed.initialize(this);
      emit("init", this.#info.id, type, trigger, resource);
    }

    static {
      // The host bridge must use the same private lifecycle operations as runInAsyncScope().
      resourceBefore = (resource) => resource.#before(true);
      resourceAfter = (resource) => resource.#after();
    }

    #before(host = false) {
      const info = this.#info;
      const next = { id: info.id, trigger: info.trigger, resource: info.resource, job: ops.currentJob(), host };
      stack.push(current);
      current = next;
      activeDepth++;
      try {
        if (hooks.size) emit("before", current.id);
      } catch (error) {
        // Host callers do not invoke after when entry fails.
        restoreResource();
        throw error;
      }
    }

    #after() {
      try {
        if (hooks.size) emit("after", current.id);
      } finally {
        restoreResource();
      }
    }

    [hostRunKey](callback, thisArg, ...args) {
      let previous = ops.capture();
      let entered = false;
      try {
        this.#before(true);
        entered = true;
        previous = ops.exchange(this.#context);
        return Reflect.apply(callback, thisArg, args);
      } finally {
        ops.exchange(previous);
        if (entered) {
          try {
            this.#after();
          } catch (error) {
            ops.exchange(previous);
            throw error;
          }
        }
      }
    }

    runInAsyncScope(callback, thisArg, ...args) {
      let previous = ops.capture();
      let entered = false;
      try {
        this.#before();
        entered = true;
        previous = ops.exchange(this.#context);
        return Reflect.apply(callback, thisArg, args);
      } finally {
        // Node runs resource hooks in the caller's store, with the resource's execution ID.
        ops.exchange(previous);
        if (entered) {
          try {
            this.#after();
          } catch (error) {
            ops.exchange(previous);
            throw error;
          }
        }
      }
    }

    bind(callback, thisArg) {
      checkFunction(callback);
      const resource = this;
      let exposed = this;
      const fixedThis = thisArg !== undefined;
      function bound(...args) {
        return resource.runInAsyncScope(callback, fixedThis ? thisArg : this, ...args);
      }
      Object.defineProperty(bound, "length", {
        value: callback.length,
        writable: false,
        enumerable: false,
        configurable: true,
      });
      const deprecate = __builtins.get("util").deprecate;
      Object.defineProperty(bound, "asyncResource", {
        enumerable: true,
        configurable: true,
        get: deprecate(function () { return exposed; }, "The asyncResource property on bound functions is deprecated", "DEP0172"),
        set: deprecate(function (value) { exposed = value; }, "The asyncResource property on bound functions is deprecated", "DEP0172"),
      });
      return bound;
    }

    emitDestroy() {
      const id = this.#info.id;
      if (hooks.size || trackedDestroy.size) queueDestroy(id);
      return this;
    }

    asyncId() { return this.#info.id; }
    triggerAsyncId() { return this.#info.trigger; }

    static bind(callback, type, thisArg) {
      checkFunction(callback);
      const resourceType = type || callback.name || "bound-anonymous-fn";
      return new AsyncResource(resourceType).bind(callback, thisArg);
    }
  }

  function currentStores() {
    const context = ops.capture();
    return context instanceof Map ? context : undefined;
  }

  function captureBinding(storage) {
    const entered = currentStores();
    const hadBinding = entered !== undefined && entered.has(storage);
    return { hadBinding, prior: hadBinding ? entered.get(storage) : undefined };
  }

  function restoreBinding(storage, snapshot) {
    const next = new Map(currentStores());
    if (snapshot.hadBinding) next.set(storage, snapshot.prior);
    else next.delete(storage);
    ops.exchange(next);
  }

  class RunScope {
    #storage;
    #snapshot;
    #disposed = false;

    constructor(storage, store) {
      this.#storage = storage;
      this.#snapshot = captureBinding(storage);
      storage.enterWith(store);
    }

    dispose() {
      if (this.#disposed) return;
      this.#disposed = true;
      restoreBinding(this.#storage, this.#snapshot);
    }

    [Symbol.dispose]() {
      this.dispose();
    }
  }

  class AsyncLocalStorage {
    #defaultValue;
    #name;

    constructor(options = {}) {
      if (options === null || typeof options !== "object" || Array.isArray(options)) {
        throw argumentError("options", "of type object");
      }
      this.#defaultValue = options.defaultValue;
      this.#name = options.name === undefined ? "" : String(options.name);
    }

    get name() { return this.#name; }

    getStore() {
      const context = currentStores();
      return context && context.has(this) ? context.get(this) : this.#defaultValue;
    }

    enterWith(store) {
      const context = new Map(currentStores());
      context.set(this, store);
      ops.exchange(context);
    }

    run(store, callback, ...args) {
      checkFunction(callback, "callback");
      if (Object.is(this.getStore(), store)) return Reflect.apply(callback, null, args);
      // Capture presence separately from getStore(): an absent binding is not the same as an
      // explicit undefined value or defaultValue, and restoring with enterWith() would retain
      // every fresh instance in the active context map.
      const snapshot = captureBinding(this);
      this.enterWith(store);
      try {
        return Reflect.apply(callback, null, args);
      } finally {
        restoreBinding(this, snapshot);
      }
    }

    exit(callback, ...args) {
      return this.run(undefined, callback, ...args);
    }

    disable() {
      // Node removes the store from the active frame, including callbacks sharing that frame.
      // Previously captured frames from a completed run() keep their own stores.
      const context = currentStores();
      if (context) context.delete(this);
    }

    withScope(store) {
      return new RunScope(this, store);
    }

    static bind(callback) {
      return AsyncResource.bind(callback);
    }

    static snapshot() {
      const resource = new AsyncResource("bound-anonymous-fn");
      return resource.bind((callback, ...args) => {
        checkFunction(callback);
        return Reflect.apply(callback, undefined, args);
      });
    }
  }

  function routeError(error, promise) {
    return domainErrorHandler ? domainErrorHandler(error, promise) : false;
  }

  function invokeCallback(resource, callback, thisArg, args = []) {
    const run = resource[hostRunKey] ? resource[hostRunKey].bind(resource) : resource.runInAsyncScope.bind(resource);
    return run(() => {
      try {
        return Reflect.apply(callback, thisArg, args);
      } catch (error) {
        if (!routeError(error)) throw error;
      }
    });
  }

  // A deferred stream dispatch can submit a chain of ticks that Node
  // would drain before promise jobs. Only nextTick inherits this marker.
  let tickOrigin;
  // Nested ticks retain the FIFO order of their outermost callbacks.
  let tickRoot;
  function withTickOrigin(origin, callback) {
    const previous = tickOrigin;
    origin.dispatched = nextId;
    tickOrigin = origin;
    try { return callback(); }
    finally { tickOrigin = previous; }
  }
  const rawNextTick = process.nextTick;
  process.nextTick = function (callback, ...args) {
    checkFunction(callback, "callback");
    const resource = new AsyncResource("TickObject", { requireManualDestroy: true });
    const origin = tickOrigin;
    const root = tickRoot || { id: nextId, beforeJobs: !ops.inMicrotaskCheckpoint() };
    rawNextTick(() => {
      const previous = tickOrigin;
      const previousRoot = tickRoot;
      tickRoot = root;
      tickOrigin = origin;
      try {
        invokeCallback(resource, callback, undefined, args);
      } finally {
        tickRoot = previousRoot;
        tickOrigin = previous;
        resource.emitDestroy();
      }
    });
  };

  ops.setLifecycle({
    init: (type) => new AsyncResource(type, hostOptions),
    before: resourceBefore,
    after: resourceAfter,
    destroy: (resource) => resource.emitDestroy(),
    checkpoint,
    error: error => routeError(error),
    rejection: (promise, error) => routeError(error, promise),
  });

  const exports = {
    // Provider constants follow Node.js 24.22.1; native resource coverage differs.
    asyncWrapProviders: Object.freeze({
      NONE: 0,
      DIRHANDLE: 1,
      DNSCHANNEL: 2,
      ELDHISTOGRAM: 3,
      FILEHANDLE: 4,
      FILEHANDLECLOSEREQ: 5,
      BLOBREADER: 6,
      FSEVENTWRAP: 7,
      FSREQCALLBACK: 8,
      FSREQPROMISE: 9,
      GETADDRINFOREQWRAP: 10,
      GETNAMEINFOREQWRAP: 11,
      HEAPSNAPSHOT: 12,
      HTTP2SESSION: 13,
      HTTP2STREAM: 14,
      HTTP2PING: 15,
      HTTP2SETTINGS: 16,
      HTTPINCOMINGMESSAGE: 17,
      HTTPCLIENTREQUEST: 18,
      LOCKS: 19,
      JSSTREAM: 20,
      JSUDPWRAP: 21,
      MESSAGEPORT: 22,
      PIPECONNECTWRAP: 23,
      PIPESERVERWRAP: 24,
      PIPEWRAP: 25,
      PROCESSWRAP: 26,
      PROMISE: 27,
      QUERYWRAP: 28,
      QUIC_ENDPOINT: 29,
      QUIC_LOGSTREAM: 30,
      QUIC_SESSION: 31,
      QUIC_STREAM: 32,
      QUIC_UDP: 33,
      SHUTDOWNWRAP: 34,
      SIGNALWRAP: 35,
      STATWATCHER: 36,
      STREAMPIPE: 37,
      TCPCONNECTWRAP: 38,
      TCPSERVERWRAP: 39,
      TCPWRAP: 40,
      TTYWRAP: 41,
      UDPSENDWRAP: 42,
      UDPWRAP: 43,
      SIGINTWATCHDOG: 44,
      WORKER: 45,
      WORKERCPUPROFILE: 46,
      WORKERCPUUSAGE: 47,
      WORKERHEAPPROFILE: 48,
      WORKERHEAPSNAPSHOT: 49,
      WORKERHEAPSTATISTICS: 50,
      WRITEWRAP: 51,
      ZLIB: 52,
      CHECKPRIMEREQUEST: 53,
      PBKDF2REQUEST: 54,
      KEYPAIRGENREQUEST: 55,
      KEYGENREQUEST: 56,
      KEYEXPORTREQUEST: 57,
      ARGON2REQUEST: 58,
      CIPHERREQUEST: 59,
      DERIVEBITSREQUEST: 60,
      HASHREQUEST: 61,
      RANDOMBYTESREQUEST: 62,
      RANDOMPRIMEREQUEST: 63,
      SCRYPTREQUEST: 64,
      SIGNREQUEST: 65,
      TLSWRAP: 66,
      VERIFYREQUEST: 67,
    }),
    AsyncLocalStorage,
    AsyncResource,
    createHook,
    executionAsyncId: () => executionInfo().id,
    triggerAsyncId: () => executionInfo().trigger,
    executionAsyncResource: () => executionInfo().resource,
  };
  __builtins.set("async_hooks", exports);
  return {
    AsyncResource,
    withTickOrigin,
    tickOrigin: () => tickOrigin,
    // Resource IDs give submission and dispatch boundaries without adding queue entries.
    captureTickOrigin: () => ({
      submitted: nextId,
      beforeJobs: !ops.inMicrotaskCheckpoint(),
      preJobTick: tickRoot?.beforeJobs,
    }),
    tickPrecedesDispatch: origin => tickRoot?.id > origin.submitted && tickRoot.id <= origin.dispatched,
    inPreJobTick: () => tickRoot?.beforeJobs,
    inMicrotaskCheckpoint: ops.inMicrotaskCheckpoint,
    microtaskCheckpoint: ops.microtaskCheckpoint,
    executionAsyncId: () => executionInfo().id,
    // The innermost host invocation, ignoring synchronous user scopes.
    // Stream delivery seals compare this so a drain made inside a
    // short-lived resource scope still matches its EOF outside it.
    invocationAsyncId: () => {
      for (let entry = current, i = stack.length; ; entry = stack[--i]) {
        if (entry.host) return entry.id;
        if (i === 0) return entry.id;
      }
    },
    managedResource: (type, resource, initialize) => new AsyncResource(type, {
      requireManualDestroy: true,
      [managedResourceKey]: { resource, initialize },
    }),
    invokeCallback,
    setDomainErrorHandler(callback) { domainErrorHandler = callback; },
    promiseHooks: v8PromiseHooks,
  };
})();
