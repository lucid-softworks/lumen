// DOMException + the DOM event model, flattened: one target, no tree, no capture phase.

// The names that have a legacy code, with the constant for it. The code is the position, counting from 1.
const legacyErrors = [
  ["IndexSizeError", "INDEX_SIZE_ERR"],
  [null, "DOMSTRING_SIZE_ERR"],
  ["HierarchyRequestError", "HIERARCHY_REQUEST_ERR"],
  ["WrongDocumentError", "WRONG_DOCUMENT_ERR"],
  ["InvalidCharacterError", "INVALID_CHARACTER_ERR"],
  [null, "NO_DATA_ALLOWED_ERR"],
  ["NoModificationAllowedError", "NO_MODIFICATION_ALLOWED_ERR"],
  ["NotFoundError", "NOT_FOUND_ERR"],
  ["NotSupportedError", "NOT_SUPPORTED_ERR"],
  ["InUseAttributeError", "INUSE_ATTRIBUTE_ERR"],
  ["InvalidStateError", "INVALID_STATE_ERR"],
  ["SyntaxError", "SYNTAX_ERR"],
  ["InvalidModificationError", "INVALID_MODIFICATION_ERR"],
  ["NamespaceError", "NAMESPACE_ERR"],
  ["InvalidAccessError", "INVALID_ACCESS_ERR"],
  [null, "VALIDATION_ERR"],
  ["TypeMismatchError", "TYPE_MISMATCH_ERR"],
  ["SecurityError", "SECURITY_ERR"],
  ["NetworkError", "NETWORK_ERR"],
  ["AbortError", "ABORT_ERR"],
  ["URLMismatchError", "URL_MISMATCH_ERR"],
  ["QuotaExceededError", "QUOTA_EXCEEDED_ERR"],
  ["TimeoutError", "TIMEOUT_ERR"],
  ["InvalidNodeTypeError", "INVALID_NODE_TYPE_ERR"],
  ["DataCloneError", "DATA_CLONE_ERR"],
];

class DOMException extends Error {
  #name;
  // Node also takes `{ name, cause }` in place of the name.
  constructor(message = "", options = "Error") {
    super(message);
    if (options !== null && typeof options === "object") {
      this.#name = String(options.name);
      if ("cause" in options) {
        Object.defineProperty(this, "cause", { value: options.cause, writable: true, configurable: true });
      }
    } else {
      this.#name = String(options);
    }
  }
  get name() {
    return this.#name;
  }
  get code() {
    return legacyErrors.findIndex(([name]) => name === this.#name) + 1;
  }
}
for (const key of ["name", "code"]) Object.defineProperty(DOMException.prototype, key, { enumerable: true });
legacyErrors.forEach(([, constant], index) => {
  const descriptor = { value: index + 1, enumerable: true };
  Object.defineProperty(DOMException, constant, descriptor);
  Object.defineProperty(DOMException.prototype, constant, descriptor);
});

// Brand platform objects at construction so cloning never enumerates their
// implementation fields, even if the caller changes the prototype.
const uncloneableObjects = new WeakSet();

class Event {
  constructor(type, init = {}) {
    uncloneableObjects.add(this);
    if (arguments.length === 0) {
      throw new TypeError("Event constructor requires a type");
    }
    init = init && typeof init === "object" ? init : {};
    this.type = String(type);
    this.bubbles = !!init.bubbles;
    this.cancelable = !!init.cancelable;
    this.composed = !!init.composed;
    this.defaultPrevented = false;
    this.target = null;
    this.currentTarget = null;
    this.eventPhase = Event.AT_TARGET;
    this.isTrusted = false;
    this.timeStamp = performance.now();
    this._propagationStopped = false;
    this._immediateStopped = false;
  }
  preventDefault() {
    if (this.cancelable) this.defaultPrevented = true;
  }
  stopPropagation() {
    this._propagationStopped = true;
  }
  stopImmediatePropagation() {
    this._propagationStopped = true;
    this._immediateStopped = true;
  }
}
Event.NONE = 0;
Event.CAPTURING_PHASE = 1;
Event.AT_TARGET = 2;
Event.BUBBLING_PHASE = 3;

class CustomEvent extends Event {
  #detail;
  constructor(type, init = {}) {
    if (arguments.length === 0) {
      throw new TypeError("CustomEvent constructor requires a type");
    }
    super(type, init);
    this.#detail = (init && "detail" in init ? init.detail : null) ?? null;
  }
  get detail() {
    return this.#detail;
  }
}
Object.defineProperty(CustomEvent.prototype, "detail", { enumerable: true });

// The Web IDL type tag: Object.prototype.toString.call(value) gives "[object <name>]".
function defineTypeTag(interfaceObject) {
  Object.defineProperty(interfaceObject.prototype, Symbol.toStringTag, {
    value: interfaceObject.name,
    configurable: true,
  });
}
defineTypeTag(CustomEvent);

const dispatchingEvents = new WeakSet();
const nodePortMessages = new WeakMap();
const messageEmptyHooks = new WeakMap();

function removeListenerAt(target, type, list, index) {
  list[index].removed = true;
  list.splice(index, 1);
  if (type === "abort") updateAbortSignalRetention(target);
  if (type === "message" && !list.length) messageEmptyHooks.get(target)?.();
}

class EventTarget {
  constructor() {
    uncloneableObjects.add(this);
    this._listeners = new Map();
  }
  addEventListener(type, callback, options = {}) {
    if (callback === null || callback === undefined) return;
    if (typeof options === "boolean") options = { capture: options };
    options = options && typeof options === "object" ? options : {};
    const key = String(type);
    let list = this._listeners.get(key);
    if (!list) {
      list = [];
      this._listeners.set(key, list);
    }
    const capture = !!options.capture;
    if (list.some((l) => l.callback === callback && l.capture === capture)) return;
    if (options.signal) {
      if (options.signal.aborted) return;
      options.signal.addEventListener("abort", () => {
        this.removeEventListener(key, callback, { capture });
      });
    }
    list.push({ callback, capture, once: !!options.once, removed: false });
    if (key === "abort") updateAbortSignalRetention(this);
  }
  removeEventListener(type, callback, options = {}) {
    if (typeof options === "boolean") options = { capture: options };
    options = options && typeof options === "object" ? options : {};
    const key = String(type);
    const list = this._listeners.get(key);
    if (!list) return;
    const capture = !!options.capture;
    const i = list.findIndex((l) => l.callback === callback && l.capture === capture);
    if (i >= 0) removeListenerAt(this, key, list, i);
  }
  dispatchEvent(event) {
    if (!(event instanceof Event)) {
      throw new TypeError("dispatchEvent expects an Event");
    }
    if (dispatchingEvents.has(event)) {
      throw new DOMException("The event is already being dispatched", "InvalidStateError");
    }
    dispatchingEvents.add(event);
    try {
      event.target = this;
      event.currentTarget = this;
      // DOM "invoke" snapshots each phase separately. Node ports take both
      // snapshots before capture so new listeners start with the next message.
      let nonCapture;
      for (const capture of [true, false]) {
        if (event._propagationStopped) break;
        const type = event.type;
        const list = this._listeners.get(type) ?? [];
        const listeners = nonCapture ?? list.filter((l) => l.capture === capture);
        if (capture && type === "message" && nodePortMessages.get(event) === this) {
          nonCapture = list.filter((l) => !l.capture);
        }
        for (const entry of listeners) {
          if (event._immediateStopped) break;
          if (entry.removed) continue;
          if (entry.once) {
            removeListenerAt(this, type, list, list.indexOf(entry));
          }
          try {
            if (typeof entry.callback === "function") {
              entry.callback.call(this, event);
            } else if (entry.callback && typeof entry.callback.handleEvent === "function") {
              entry.callback.handleEvent(event);
            }
          } catch (e) {
            // A listener throwing must not break dispatch (the spec "reports" the exception).
            console.error("Uncaught (in event listener)", e instanceof Error ? `${e.name}: ${e.message}` : String(e));
          }
        }
      }
      return !event.defaultPrevented;
    } finally {
      dispatchingEvents.delete(event);
      event.currentTarget = null;
      event._propagationStopped = false;
      event._immediateStopped = false;
    }
  }
}

const kSignalCreate = Symbol("AbortSignal-internal-create");
// Signals the constructor has initialized: `instanceof` also accepts Object.create(prototype).
const abortSignals = new WeakMap();
const abortSignalRoots = new WeakMap();
const abortSignalDependents = new WeakMap();

function followAbortSignal(source) {
  const signal = new AbortSignal(kSignalCreate);
  const sourceState = abortSignals.get(source);
  if (sourceState.aborted) {
    const state = abortSignals.get(signal);
    state.aborted = true;
    state.reason = sourceState.reason;
    return signal;
  }
  // Flatten chains so cloned Requests do not depend on intermediate signals surviving.
  const root = abortSignalRoots.get(source)?.deref() ?? source;
  let dependents = abortSignalDependents.get(root);
  if (!dependents) {
    dependents = { refs: [], sweepAt: 32, retained: new Set() };
    abortSignalDependents.set(root, dependents);
  } else if (dependents.refs.length >= dependents.sweepAt) {
    // Give GC room to collect abandoned dependents without scanning on every Request.
    dependents.refs = dependents.refs.filter((ref) => ref.deref() !== undefined);
    dependents.sweepAt = Math.max(32, dependents.refs.length * 2);
  }
  dependents.refs.push(new WeakRef(signal));
  abortSignalRoots.set(signal, new WeakRef(root));
  return signal;
}

function updateAbortSignalRetention(signal) {
  const root = abortSignalRoots.get(signal)?.deref();
  if (root === undefined) return;
  const retained = abortSignalDependents.get(root)?.retained;
  if (!retained) return;
  // Keep observable abort callbacks alive; an unobserved dependent can be collected.
  if (signal._listeners.get("abort")?.length) {
    retained.add(signal);
  } else {
    retained.delete(signal);
  }
}

class AbortSignal extends EventTarget {
  constructor(token) {
    if (token !== kSignalCreate) throw new TypeError("Illegal constructor");
    super();
    abortSignals.set(this, { aborted: false, reason: undefined });
  }
  get aborted() { return abortSignals.get(this).aborted; }
  get reason() { return abortSignals.get(this).reason; }
  #onabort = null;
  get onabort() { return this.#onabort; }
  set onabort(callback) {
    // The handler has one listener slot; replacing it preserves registration order.
    if (typeof callback === "function" && typeof this.#onabort !== "function") {
      super.addEventListener("abort", this.#callOnAbort);
    } else if (typeof callback !== "function" && typeof this.#onabort === "function") {
      super.removeEventListener("abort", this.#callOnAbort);
    }
    this.#onabort = callback;
  }
  #callOnAbort(event) {
    this.#onabort.call(this, event);
  }
  throwIfAborted() {
    const state = abortSignals.get(this);
    if (state.aborted) throw state.reason;
  }
  _doAbort(reason) {
    const state = abortSignals.get(this);
    if (state.aborted) return;
    state.aborted = true;
    state.reason =
      reason !== undefined
        ? reason
        : new DOMException("signal is aborted without reason", "AbortError");
    const toNotify = [];
    const dependents = abortSignalDependents.get(this);
    if (dependents) {
      abortSignalDependents.delete(this);
      for (const ref of dependents.refs) {
        const signal = ref.deref();
        if (!signal) continue;
        abortSignalRoots.delete(signal);
        const dependent = abortSignals.get(signal);
        if (!dependent.aborted) {
          dependent.aborted = true;
          dependent.reason = state.reason;
          toNotify.push(signal);
        }
      }
    }
    // State changes first so source listeners also observe already-aborted dependents.
    this.#dispatchAbort();
    for (const signal of toNotify) signal.#dispatchAbort();
  }
  #dispatchAbort() {
    super.dispatchEvent(new Event("abort"));
  }
  static abort(reason) {
    const signal = new AbortSignal(kSignalCreate);
    signal._doAbort(reason);
    return signal;
  }
  static timeout(ms) {
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(new DOMException("signal timed out", "TimeoutError")), ms);
    // As in Node, the timeout alone does not keep the process alive. A replaced setTimeout may return a number.
    timer?.unref?.();
    return controller.signal;
  }
}

class AbortController {
  constructor() {
    this.signal = new AbortSignal(kSignalCreate);
  }
  abort(reason) {
    this.signal._doAbort(reason);
  }
}

globalThis.DOMException = DOMException;
globalThis.Event = Event;
globalThis.CustomEvent = CustomEvent;
globalThis.EventTarget = EventTarget;
globalThis.AbortSignal = AbortSignal;
globalThis.AbortController = AbortController;

Object.defineProperty(globalThis, "__lumenRegisterMessageEmptyHook", {
  value(target, cb) {
    if (!messageEmptyHooks.has(target)) messageEmptyHooks.set(target, cb);
  },
  enumerable: false,
  configurable: true,
  writable: false,
});
