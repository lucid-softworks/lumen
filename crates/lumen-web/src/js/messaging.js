// Channel messaging (HTML §9.4) + the web event classes beyond the DOM core: MessageEvent,
// CloseEvent, ErrorEvent, PromiseRejectionEvent, MessageChannel/MessagePort (in-process
// entangled pair), BroadcastChannel, and AbortSignal.any. Message data is
// serialized SYNCHRONOUSLY at postMessage time via structuredClone and delivered as a task;
// each BroadcastChannel receiver gets its own clone (mutation isolation, like the spec's
// per-destination deserialize).

class MessageEvent extends Event {
  constructor(type, init = {}) {
    super(type, init);
    init = init && typeof init === "object" ? init : {};
    this.data = "data" in init ? init.data : null;
    this.origin = "origin" in init ? String(init.origin) : "";
    this.lastEventId = "lastEventId" in init ? String(init.lastEventId) : "";
    this.source = "source" in init ? init.source : null;
    this.ports = Object.freeze("ports" in init && init.ports ? [...init.ports] : []);
  }
}

class CloseEvent extends Event {
  constructor(type, init = {}) {
    super(type, init);
    init = init && typeof init === "object" ? init : {};
    const code = Number(init.code);
    this.wasClean = !!init.wasClean;
    this.code = Number.isFinite(code) ? code & 0xffff : 0;
    this.reason = "reason" in init ? String(init.reason) : "";
  }
}

class ErrorEvent extends Event {
  constructor(type, init = {}) {
    super(type, init);
    init = init && typeof init === "object" ? init : {};
    const num = (v) => (Number.isFinite(Number(v)) ? Number(v) >>> 0 : 0);
    this.message = "message" in init ? String(init.message) : "";
    this.filename = "filename" in init ? String(init.filename) : "";
    this.lineno = "lineno" in init ? num(init.lineno) : 0;
    this.colno = "colno" in init ? num(init.colno) : 0;
    this.error = "error" in init ? init.error : undefined;
  }
}

class PromiseRejectionEvent extends Event {
  constructor(type, init) {
    if (!init || typeof init !== "object" || !("promise" in init)) {
      throw new TypeError("PromiseRejectionEvent requires an init with a promise");
    }
    super(type, init);
    this.promise = init.promise;
    this.reason = "reason" in init ? init.reason : undefined;
  }
}

for (const event of [MessageEvent, CloseEvent, ErrorEvent, PromiseRejectionEvent]) defineTypeTag(event);

// Event-handler IDL attribute (`onmessage` and friends): the assigned function participates in
// dispatch as a real listener, so handler + addEventListener fire in registration order.
function defineEventHandler(proto, name, afterSet) {
  const listeners = new WeakMap();
  const handlers = new WeakMap();
  Object.defineProperty(proto, `on${name}`, {
    configurable: true,
    get() {
      return handlers.get(this) ?? null;
    },
    set(fn) {
      const old = listeners.get(this);
      if (old) this.removeEventListener(name, old);
      if (typeof fn === "function") {
        handlers.set(this, fn);
        const wrapped = (e) => fn.call(this, e);
        listeners.set(this, wrapped);
        this.addEventListener(name, wrapped);
      } else {
        handlers.delete(this);
        listeners.delete(this);
      }
      if (afterSet) afterSet(this);
    },
  });
}

// Port tasks must keep running when user code replaces the global timers.
const schedulePortTask = globalThis.setTimeout;
const kPortCreate = Symbol("MessagePort-create");

class MessagePort extends EventTarget {
  #context;
  constructor(token) {
    if (token !== kPortCreate) throw new TypeError("Illegal constructor");
    super();
    this.#context = __webAsyncContext.capture();
    // Keep the entangled pair and EventTarget state out of JSON and object spreads.
    Object.defineProperties(this, {
      _listeners: { enumerable: false },
      _other: { value: null, writable: true },
      _queue: { value: [], writable: true },
      _started: { value: false, writable: true },
      _closed: { value: false, writable: true },
      _closing: { value: false, writable: true }, // peer closed with messages pending
    });
  }
  postMessage(message, options) {
    if (this._closed) return;
    const transfer = Array.isArray(options)
      ? options
      : options && typeof options === "object" && options.transfer
        ? options.transfer
        : [];
    // A remote peer must encode port transfers on its own worker wire.
    if (this._other?._post && transfer.some(item => item instanceof MessagePort)) {
      if (transfer.includes(this)) throw new DOMException("Cannot transfer the source port", "DataCloneError");
      return this._other._post(message, transfer);
    }
    // Serialize NOW (spec order — later mutations of `message` are invisible to the receiver);
    // a DataCloneError propagates to the caller.
    const data = transfer.length ? structuredClone(message, { transfer }) : structuredClone(message);
    const target = this._other;
    if (!target || target._closed) return;
    target._enqueue(data);
  }
  _enqueue(data) {
    // Synchronous readers and delivery tasks consume the same FIFO. A
    // ticket distinguishes equal values when a reader wins the race.
    const entry = { data, scheduled: false };
    this._queue.push(entry);
    if (this._started) this._schedule(entry);
  }
  start() {
    if (this._started || this._closed) return;
    this._started = true;
    for (const entry of this._queue) this._schedule(entry);
  }
  _schedule(entry) {
    if (entry.scheduled) return;
    entry.scheduled = true;
    schedulePortTask(() => {
      entry.scheduled = false;
      if (this._closed || !this._started || this._queue[0] !== entry) return;
      this._queue.shift();
      this._dispatch(entry.data);
      if (this._closing && !this._queue.length) this._otherClosed();
    }, 0);
  }
  close() {
    if (this._closed) return;
    this._closed = true;
    const other = this._other;
    this._other = null;
    schedulePortTask(() => this.dispatchEvent(new Event("close")), 0);
    if (other) {
      other._other = null;
      // Runs after the timers that deliver messages posted before the close.
      schedulePortTask(() => other._otherClosed(), 0);
    }
  }
  _otherClosed() {
    if (this._closed) return;
    this._closing = this._queue.length > 0;
    if (this._closing) return; // called again once the last message is delivered
    this._closed = true;
    this.dispatchEvent(new Event("close"));
  }
  _dispatch(data, snapshotListeners = false) {
    if (this._closed) return;
    __webAsyncContext.run(this.#context, () => {
      const event = new MessageEvent("message", { data });
      if (snapshotListeners) nodePortMessages.set(event, this);
      try {
        this.dispatchEvent(event);
      } finally {
        if (snapshotListeners) nodePortMessages.delete(event);
      }
    });
  }
}
defineEventHandler(MessagePort.prototype, "message", (port) => port.start());
defineEventHandler(MessagePort.prototype, "messageerror");
defineEventHandler(MessagePort.prototype, "close");

class MessageChannel {
  constructor() {
    const port1 = new MessagePort(kPortCreate);
    const port2 = new MessagePort(kPortCreate);
    port1._other = port2;
    port2._other = port1;
    this.port1 = port1;
    this.port2 = port2;
  }
}

// Same-realm broadcast registry: name -> Set of live channels.
const broadcastChannels = new Map();

class BroadcastChannel extends EventTarget {
  #context;
  constructor(name) {
    if (arguments.length === 0) {
      throw new TypeError("BroadcastChannel requires a name");
    }
    super();
    this.#context = __webAsyncContext.capture();
    this.name = String(name);
    this._closed = false;
    let set = broadcastChannels.get(this.name);
    if (!set) {
      set = new Set();
      broadcastChannels.set(this.name, set);
    }
    set.add(this);
    this._subscription = globalThis.__lumenWorkerOps?.subscribe(this.name, bytes => {
      if (!this._closed) this.dispatchEvent(new MessageEvent("message", {
        data: globalThis.__deserializeClone(bytes),
      }));
    });
  }
  postMessage(message) {
    if (this._closed) {
      throw new DOMException("BroadcastChannel is closed", "InvalidStateError");
    }
    const data = structuredClone(message); // serialize now, once
    if (this._subscription !== undefined) {
      globalThis.__lumenWorkerOps.broadcast(this._subscription, globalThis.__serializeForClone(data));
    }
    const peers = [...(broadcastChannels.get(this.name) ?? [])].filter(
      (c) => c !== this && !c._closed,
    );
    setTimeout(() => {
      for (const peer of peers) {
        if (peer._closed) continue;
        __webAsyncContext.run(peer.#context, () => {
          peer.dispatchEvent(new MessageEvent("message", { data: structuredClone(data) }));
        });
      }
    }, 0);
  }
  close() {
    this._closed = true;
    if (this._subscription !== undefined) {
      globalThis.__lumenWorkerOps.unsubscribe(this._subscription);
      this._subscription = undefined;
    }
    const set = broadcastChannels.get(this.name);
    if (set) {
      set.delete(this);
      if (set.size === 0) broadcastChannels.delete(this.name);
    }
  }
}
defineTypeTag(BroadcastChannel);
defineEventHandler(BroadcastChannel.prototype, "message");
defineEventHandler(BroadcastChannel.prototype, "messageerror");

AbortSignal.any = function any(signals) {
  const list = [...signals];
  const controller = new AbortController();
  for (const s of list) {
    if (s.aborted) {
      controller.abort(s.reason);
      return controller.signal;
    }
  }
  for (const s of list) {
    s.addEventListener("abort", () => controller.abort(s.reason), { once: true });
  }
  return controller.signal;
};

globalThis.MessageEvent = MessageEvent;
globalThis.CloseEvent = CloseEvent;
globalThis.ErrorEvent = ErrorEvent;
globalThis.PromiseRejectionEvent = PromiseRejectionEvent;
globalThis.MessagePort = MessagePort;
globalThis.MessageChannel = MessageChannel;
globalThis.BroadcastChannel = BroadcastChannel;
