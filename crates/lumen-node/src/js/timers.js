// node:timers and node:timers/promises.
//
// The globals `setTimeout`/`setInterval`/`clearTimeout`/`clearInterval`/`setImmediate` exist (the
// timer op crate). `setTimeout`/`setInterval` return cancellable ids; `setImmediate` is fire-once
// and returns nothing, so here it is wrapped in a small cancellable handle so `clearImmediate`
// can actually cancel it (never a silent no-op). `timers/promises` layers Node's promise/async-
// iterator forms — with `AbortSignal` support — over those same primitives.

{
  const rawSetTimeout = globalThis.setTimeout;
  const rawClearTimeout = globalThis.clearTimeout;
  const rawSetInterval = globalThis.setInterval;
  const gSetImmediate = globalThis.setImmediate;
  const setTimerRef = globalThis.__timers.setRef;
  const cancelImmediate = globalThis.__timers.cancelImmediate;
  const immediateCallbacks = new WeakMap();
  delete globalThis.__timers;

  // Keep the raw numeric ids in the timer substrate for web embedders. Node exposes handles
  // whose liveness can be changed independently of cancellation, and accepts their numeric
  // primitive in either clear function. Reference state remains observable after cancellation.
  const activeTimers = new Map();
  const timerResource = Symbol("timerResource");
  class Timeout {
    constructor() {
      this._id = 0;
      this._referenced = true;
      this[timerResource] = __asyncContext.managedResource("Timeout", this);
    }
    ref() { this._referenced = true; setTimerRef(this._id, true); return this; }
    unref() { this._referenced = false; setTimerRef(this._id, false); return this; }
    hasRef() { return this._referenced; }
    [Symbol.toPrimitive]() { return this._id; }
    close() { gClearTimeout(this); return this; }
    [Symbol.dispose]() { gClearTimeout(this); }
  }
  function scheduleTimer(callback, delay, args, repeat) {
    if (typeof callback !== "function") {
      throw new TypeError('The "callback" argument must be of type function');
    }
    const handle = new Timeout();
    const schedule = repeat ? rawSetInterval : rawSetTimeout;
    handle._id = schedule(() => {
      // Cancellation may happen after the runtime has collected this callback's batch.
      if (!activeTimers.has(handle._id)) return;
      try {
        __asyncContext.invokeCallback(handle[timerResource], callback, handle, args);
      } finally {
        if (!repeat) {
          activeTimers.delete(handle._id);
          handle[timerResource].emitDestroy();
        }
      }
    }, delay);
    activeTimers.set(handle._id, handle);
    return handle;
  }
  function gClearTimeout(timer) {
    if (timer === undefined || timer === null) return;
    const id = Number(timer);
    const handle = activeTimers.get(id);
    if (handle) {
      activeTimers.delete(id);
      handle[timerResource].emitDestroy();
    }
    rawClearTimeout(id);
  }
  const gClearInterval = gClearTimeout;
  const gSetTimeout = (callback, delay, ...args) => scheduleTimer(callback, delay, args, false);
  const gSetInterval = (callback, delay, ...args) => scheduleTimer(callback, delay, args, true);
  globalThis.setTimeout = gSetTimeout;
  globalThis.setInterval = gSetInterval;
  globalThis.clearTimeout = gClearTimeout;
  globalThis.clearInterval = gClearInterval;

  // --- setImmediate / clearImmediate as cancellable handles ------------------------------------
  class Immediate {
    constructor() {
      this._cleared = false;
      this[timerResource] = __asyncContext.managedResource("Immediate", this);
    }
    ref() { return this; }
    unref() { return this; }
    hasRef() { return true; }
    [Symbol.dispose]() { clearImmediate(this); }
  }
  function setImmediate(callback, ...args) {
    if (typeof callback !== "function") throw new TypeError('The "callback" argument must be of type function');
    const handle = new Immediate();
    const run = () => {
      immediateCallbacks.delete(handle);
      if (handle._cleared) return;
      try {
        __asyncContext.invokeCallback(handle[timerResource], callback, handle, args);
      } finally {
        handle._cleared = true;
        handle[timerResource].emitDestroy();
      }
    };
    immediateCallbacks.set(handle, run);
    gSetImmediate(run);
    return handle;
  }
  function clearImmediate(handle) {
    if (handle && typeof handle === "object" && !handle._cleared) {
      handle._cleared = true;
      const run = immediateCallbacks.get(handle);
      if (run) cancelImmediate(run);
      immediateCallbacks.delete(handle);
      if (handle[timerResource]) handle[timerResource].emitDestroy();
    }
  }

  globalThis.setImmediate = setImmediate;
  globalThis.clearImmediate = clearImmediate;

  // --- legacy "unenrolled timer" API (deprecated, still exported) -------------------------------
  // Operates on an object carrying `_onTimeout` and `_idleTimeout` (ms). `active`/`_unrefActive`
  // (re)arm the timer; `enroll`/`unenroll` set/clear its duration.
  function enroll(item, msecs) {
    item._idleTimeout = msecs;
    if (item._idleTimeoutId != null) { gClearTimeout(item._idleTimeoutId); item._idleTimeoutId = null; }
    return item;
  }
  function unenroll(item) {
    if (item && item._idleTimeoutId != null) { gClearTimeout(item._idleTimeoutId); item._idleTimeoutId = null; }
    if (item) item._idleTimeout = -1;
    return item;
  }
  function active(item) {
    if (!item || typeof item._idleTimeout !== "number" || item._idleTimeout < 0) return;
    if (item._idleTimeoutId != null) gClearTimeout(item._idleTimeoutId);
    item._idleTimeoutId = gSetTimeout(() => {
      if (typeof item._onTimeout === "function") item._onTimeout();
    }, item._idleTimeout);
  }
  function _unrefActive(item) {
    active(item);
    if (item && item._idleTimeoutId != null) item._idleTimeoutId.unref();
  }

  // --- timers/promises -------------------------------------------------------------------------
  const abortReason = (signal) => {
    if (signal && signal.reason !== undefined) return signal.reason;
    const e = new Error("The operation was aborted");
    e.name = "AbortError";
    e.code = "ABORT_ERR";
    return e;
  };

  function setTimeoutP(delay = 1, value, options = {}) {
    const signal = options.signal;
    return new Promise((resolve, reject) => {
      if (signal && signal.aborted) { reject(abortReason(signal)); return; }
      const onAbort = () => { gClearTimeout(id); reject(abortReason(signal)); };
      const id = gSetTimeout(() => {
        if (signal) signal.removeEventListener("abort", onAbort);
        resolve(value);
      }, delay);
      if (options.ref === false) id.unref();
      if (signal) signal.addEventListener("abort", onAbort, { once: true });
    });
  }

  function setImmediateP(value, options = {}) {
    const signal = options.signal;
    return new Promise((resolve, reject) => {
      if (signal && signal.aborted) { reject(abortReason(signal)); return; }
      const handle = setImmediate(() => {
        if (signal) signal.removeEventListener("abort", onAbort);
        resolve(value);
      });
      const onAbort = () => { clearImmediate(handle); reject(abortReason(signal)); };
      if (signal) signal.addEventListener("abort", onAbort, { once: true });
    });
  }

  async function* setIntervalP(delay = 1, value, options = {}) {
    const signal = options.signal;
    if (signal && signal.aborted) throw abortReason(signal);
    while (true) {
      await setTimeoutP(delay, undefined, { signal, ref: options.ref });
      yield value;
    }
  }

  const scheduler = {
    wait: (delay, options) => setTimeoutP(delay, undefined, options),
    yield: () => setImmediateP(),
  };

  const timersPromises = {
    setTimeout: setTimeoutP,
    setImmediate: setImmediateP,
    setInterval: setIntervalP,
    scheduler,
  };
  __builtins.set("timers/promises", timersPromises);

  __builtins.set("timers", {
    setTimeout: gSetTimeout,
    clearTimeout: gClearTimeout,
    setInterval: gSetInterval,
    clearInterval: gClearInterval,
    setImmediate,
    clearImmediate,
    active,
    _unrefActive,
    enroll,
    unenroll,
    promises: timersPromises,
  });
}
