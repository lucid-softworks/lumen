// node:timers and node:timers/promises.
//
// The native queues own callback arguments and create branded handles with
// these prototypes. Web embedders retain their raw, numeric timer IDs.
{
  const { setTimeout: gSetTimeout, setInterval: gSetInterval, clearTimeout: gClearTimeout,
    clearInterval: gClearInterval, setImmediate } = globalThis;
  const { installHandles, setHooks, timerId, setRef, setImmediateRef, immediateHasRef, clearImmediate } = globalThis.__timers;
  delete globalThis.__timers;

  class Timeout {
    get _id() { return timerId(this); }
    ref() { this._referenced = true; setRef(timerId(this), true); return this; }
    unref() { this._referenced = false; setRef(timerId(this), false); return this; }
    hasRef() { return this._referenced !== false; }
    [Symbol.toPrimitive]() { return timerId(this); }
    close() { clearTimer(timerId(this)); return this; }
    [Symbol.dispose]() { clearTimer(timerId(this)); }
  }
  class Immediate {
    ref() { setImmediateRef(this, true); return this; }
    unref() { setImmediateRef(this, false); return this; }
    hasRef() { return immediateHasRef(this); }
    [Symbol.dispose]() { clearImmediate(this); }
  }
  installHandles(Timeout.prototype, Immediate.prototype);
  globalThis.clearImmediate = clearImmediate;

  const timerState = Symbol("timerState");
  const activeTimers = new Map();
  const activeImmediates = new WeakMap();

  function destroy(state) {
    if (!state || state.destroyed) return;
    state.destroyed = true;
    state.resource.emitDestroy();
    if (state.type === "Timeout") activeTimers.delete(timerId(state.handle));
    else activeImmediates.delete(state.handle);
  }

  function bindTimer(callback) {
    function bound(...args) {
      const state = bound[timerState];
      try {
        return __asyncContext.invokeCallback(state.resource, callback, state.handle, args);
      } finally {
        if (!state.repeat) destroy(state);
      }
    }
    return bound;
  }

  function initializeTimer(handle, callback, repeat, type) {
    // An init hook can cancel the already-scheduled native timer. Publish its
    // resource before dispatch so cancellation removes the state and queues destroy.
    __asyncContext.managedResource(type, handle, (resource) => {
      const state = { handle, repeat, type, destroyed: false, resource };
      callback[timerState] = state;
      if (type === "Timeout") activeTimers.set(timerId(handle), state);
      else activeImmediates.set(handle, state);
    });
  }

  const rawClearImmediate = clearImmediate;
  globalThis.clearImmediate = function (handle) {
    destroy(activeImmediates.get(handle));
    rawClearImmediate(handle);
  };
  const clearTimer = function (handle) {
    const id = Number(handle);
    destroy(activeTimers.get(id));
    gClearTimeout(id);
  };
  globalThis.clearTimeout = clearTimer;
  globalThis.clearInterval = clearTimer;
  Immediate.prototype[Symbol.dispose] = function () { globalThis.clearImmediate(this); };
  setHooks(bindTimer, initializeTimer);

  // --- legacy "unenrolled timer" API (deprecated, still exported) -------------------------------
  // Operates on an object carrying `_onTimeout` and `_idleTimeout` (ms). `active`/`_unrefActive`
  // (re)arm the timer; `enroll`/`unenroll` set/clear its duration.
  function enroll(item, msecs) {
    item._idleTimeout = msecs;
    if (item._idleTimeoutId != null) { clearTimer(item._idleTimeoutId); item._idleTimeoutId = null; }
    return item;
  }
  function unenroll(item) {
    if (item && item._idleTimeoutId != null) { clearTimer(item._idleTimeoutId); item._idleTimeoutId = null; }
    if (item) item._idleTimeout = -1;
    return item;
  }
  function active(item) {
    if (!item || typeof item._idleTimeout !== "number" || item._idleTimeout < 0) return;
    if (item._idleTimeoutId != null) clearTimer(item._idleTimeoutId);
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
    try { options = timerOptions(options); }
    catch (error) { return Promise.reject(error); }
    const signal = options.signal;
    return new Promise((resolve, reject) => {
      if (signal && signal.aborted) { reject(abortReason(signal)); return; }
      const onAbort = () => { clearTimer(id); reject(abortReason(signal)); };
      const id = gSetTimeout(() => {
        if (signal) signal.removeEventListener("abort", onAbort);
        resolve(value);
      }, delay);
      if (options.ref === false) id.unref();
      if (signal) signal.addEventListener("abort", onAbort, { once: true });
    });
  }

  function setImmediateP(value, options = {}) {
    try { options = timerOptions(options); }
    catch (error) { return Promise.reject(error); }
    const signal = options.signal;
    return new Promise((resolve, reject) => {
      if (signal && signal.aborted) { reject(abortReason(signal)); return; }
      const handle = setImmediate(() => {
        if (signal) signal.removeEventListener("abort", onAbort);
        resolve(value);
      });
      if (options.ref === false) handle.unref();
      const onAbort = () => { globalThis.clearImmediate(handle); reject(abortReason(signal)); };
      if (signal) signal.addEventListener("abort", onAbort, { once: true });
    });
  }

  async function* setIntervalP(delay = 1, value, options = {}) {
    options = timerOptions(options);
    const signal = options.signal;
    if (signal && signal.aborted) throw abortReason(signal);
    while (true) {
      await setTimeoutP(delay, undefined, { signal, ref: options.ref });
      yield value;
    }
  }

  function timerOptions(options) {
    if (options === null || typeof options !== "object" || Array.isArray(options)) {
      throw Object.assign(new TypeError('The "options" argument must be of type object'), { code: "ERR_INVALID_ARG_TYPE" });
    }
    const { signal, ref } = options;
    if (signal !== undefined && (signal === null || typeof signal !== "object" || !("aborted" in signal))) {
      throw Object.assign(new TypeError('The "options.signal" property must be an instance of AbortSignal'), {
        code: "ERR_INVALID_ARG_TYPE",
      });
    }
    if (ref !== undefined && typeof ref !== "boolean") {
      throw Object.assign(new TypeError('The "options.ref" property must be of type boolean'), { code: "ERR_INVALID_ARG_TYPE" });
    }
    return { signal, ref };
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
    clearTimeout: clearTimer,
    setInterval: gSetInterval,
    clearInterval: clearTimer,
    setImmediate,
    clearImmediate: globalThis.clearImmediate,
    active,
    _unrefActive,
    enroll,
    unenroll,
    promises: timersPromises,
  });
}
