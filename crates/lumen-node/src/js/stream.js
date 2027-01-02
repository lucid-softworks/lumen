// node:stream — a minimal but faithful streams implementation over EventEmitter. Enough for
// node:http request/response bodies and the body-parser/raw-body consumers: flowing-mode Readable
// (push/'data'/'end', pause/resume, pipe, setEncoding, async iteration), Writable (write/end,
// 'finish'/'drain'), and Duplex/Transform/PassThrough composed from them. Bodies here are already
// fully buffered by the http bridge, but stream state still follows Node's buffering contracts.

const EventEmitter = __builtins.get("events");
const applyFinal = Reflect.apply;

function Stream(opts) {
  EventEmitter.init.call(this, opts);
}
defineMethods(Stream, class extends EventEmitter {
  pipe(dest, options) {
    const source = this;
    function ondata(chunk) {
      if (dest.writable && dest.write(chunk) === false && source.pause) {
        source.pause();
      }
    }
    source.on("data", ondata);

    function ondrain() {
      if (source.readable && source.resume) {
        source.resume();
      }
    }
    dest.on("drain", ondrain);

    // If the 'end' option is not supplied, dest.end() will be called when
    // source gets the 'end' or 'close' events. Only dest.end() once.
    let didOnEnd = false;
    function onend() {
      if (didOnEnd) return;
      didOnEnd = true;
      dest.end();
    }
    function onclose() {
      if (didOnEnd) return;
      didOnEnd = true;
      if (typeof dest.destroy === "function") dest.destroy();
    }
    if (!dest._isStdio && (!options || options.end !== false)) {
      source.on("end", onend);
      source.on("close", onclose);
    }

    // Don't leave dangling pipes when there are errors.
    function cleanup() {
      if (typeof source.removeListener === "function") {
        source.removeListener("data", ondata);
        source.removeListener("end", onend);
        source.removeListener("close", onclose);
        source.removeListener("error", onerror);
        source.removeListener("end", cleanup);
        source.removeListener("close", cleanup);
      }
      if (typeof dest.removeListener === "function") {
        dest.removeListener("drain", ondrain);
        dest.removeListener("error", onerror);
        dest.removeListener("close", cleanup);
      }
    }
    function onerror(er) {
      cleanup();
      // A legacy emitter may keep its listeners private. Only re-emit
      // when the endpoint confirms that cleanup removed the last one.
      if (this.listenerCount?.("error") === 0) this.emit("error", er);
    }

    function prependErrorHandler(stream) {
      if (typeof stream.prependListener === "function") {
        stream.prependListener("error", onerror);
        return;
      }
      // Older emitters may expose only on(). Keep cleanup ahead of existing
      // once handlers when the emitter exposes its listener table.
      const errors = stream._events?.error;
      if (Array.isArray(errors)) errors.unshift(onerror);
      else if (typeof errors === "function") {
        // Node walks this hand-built pair live. Removing onerror during
        // cleanup shifts the original listener to the already visited slot.
        const pair = [onerror, errors];
        legacyPipeErrorPairs.add(pair);
        stream._events.error = pair;
      } else stream.on("error", onerror);
    }
    prependErrorHandler(source);
    prependErrorHandler(dest);
    source.on("end", cleanup);
    source.on("close", cleanup);
    dest.on("close", cleanup);

    if (typeof dest.emit === "function") dest.emit("pipe", source);
    return dest;
  }
});

function Readable(opts) {
  if (!(this instanceof Readable)) return new Readable(opts);
  if (opts === undefined) opts = {};
  Stream.call(this);
  const objectMode = !!(opts.objectMode || opts.readableObjectMode);
  this._readableState = { flowing: null, ended: false, endEmitted: false, buffer: [], length: 0, objectMode, highWaterMark: opts.highWaterMark === undefined ? getDefaultHighWaterMark(objectMode) : Number(opts.highWaterMark), encoding: null, destroyed: false, reading: false, errored: null };
  this.readable = true;
  if (opts.encoding) this.setEncoding(opts.encoding);
  if (typeof opts.read === "function") this._read = opts.read;
}
defineMethods(Readable, class extends Stream {
  _read() {}
  get readableDidRead() { return !!this._readableState.dataEmitted; }
  get readableLength() { return this._readableState.length; }
  get readableHighWaterMark() { return this._readableState.highWaterMark; }
  get readableObjectMode() { return this._readableState.objectMode; }

  push(chunk) {
    const state = this._readableState;
    if (state.initialReadWaiting) state.initialReadWaiting = false;
    if (chunk === null) {
      expireInitialRead(this._writableState, true);
      state.ended = true;
      // A canceled producer can report EOF for finished() without waking readers.
      if (state.destroyed) return false;
      // Notification alone does not consume EOF. An idle Duplex waits for
      // read() or resume(), including a read made by the listener itself.
      if (!state.flowing && autoClosingDuplex(this)) {
        const writable = this._writableState;
        const pending = writable.initialRead;
        // A pre-checkpoint flush tick precedes a job that subscribes to
        // it, even when Lumen has already run the subscribing job.
        const earlierTick = pending?.beforeJobs && duplexKinds.get(writable) === Transform &&
          __asyncContext.tickOrigin() === writable.tickOrigin;
        if (this.listenerCount("readable")) {
          // Let a custom emitter retain control of its own dispatch.
          if (!earlierTick && state.inDuplexHook) {
            // Transform exposes EOF separately from its last output.
            // A plain Duplex coalesces both into one notification,
            // unless the queued data notification came from an
            // earlier hook than this finalizer, or no initial read is
            // pending to rescue EOF afterwards: an exact-sized read
            // then needs a separate EOF wake-up to consume it.
            scheduleBufferedReadable(this, state, true, duplexKinds.get(writable) === Transform ||
              (state.readableScheduled && state.readableHookSeq !== state.duplexHookSeq) ||
              !writable.initialRead);
          } else if (!earlierTick || (pending.observers && this.emit !== EventEmitter.prototype.emit))
            this.emit("readable");
          else if (pending.observers) {
            const current = this.rawListeners("readable");
            emitListenerSnapshot(this, pending.observers.filter(fn => current.includes(fn)));
          }
        } else if (!state.readStarted && !state.buffer.length && duplexKinds.get(writable) === Duplex) {
          state.pendingEOF = true;
        }
        const drained = writable.drainedWhileFinalPending;
        if (drained) writable.drainedWhileFinalPending = false;
        const drainedDelivery = writable.drainedDeliveryId || 0;
        if (drainedDelivery) writable.drainedDeliveryId = 0;
        const drainedCheckpoint = writable.drainedCheckpointId || 0;
        if (drainedCheckpoint) writable.drainedCheckpointId = 0;
        const eofConsumed = (writable.finalPending && writable.readAfterEnd) ||
            (drained && ((drainedDelivery !== 0 && drainedDelivery === __asyncContext.invocationAsyncId()) ||
              (drainedCheckpoint !== 0 && drainedCheckpoint === __asyncContext.microtaskCheckpoint() &&
                __asyncContext.inMicrotaskCheckpoint()) ||
              (drainedDelivery === 0 && drainedCheckpoint === 0 && __asyncContext.inMicrotaskCheckpoint())));
        if (eofConsumed) maybeEmitEnd(this, true);
        else if (state.eofBufferedDispatches === undefined)
          state.eofBufferedDispatches = state.consumerDispatches || 0;
        return false;
      }
      maybeEmitEnd(this);
      return false;
    }
    if (state.destroyed) return false;
    // An empty byte chunk is a no-op in Node: it neither buffers nor
    // wakes readers, and must not strand the EOF behind it. Object
    // mode items always count, empty or not.
    if (!state.objectMode && chunk.length === 0) return true;
    // New data supersedes an earlier drain while _final was pending.
    // A listener draining this chunk sets the marker again. Stamp
    // that drain with this delivery's execution so an EOF pushed by
    // the same asynchronous callback can still consume it, without
    // extending the marker across a later asynchronous boundary.
    const deliveryId = __asyncContext.invocationAsyncId();
    if (this._writableState) {
      this._writableState.drainedWhileFinalPending = false;
      this._writableState.drainedDeliveryId = 0;
      this._writableState.drainedCheckpointId = 0;
    }
    // A deferred write produced data. An earlier empty read cannot
    // cross that data, even if another read drains it before _final.
    const hadReadAfterEnd = !!this._writableState?.readAfterEnd;
    let clearedReadAfterEnd = false;
    if (hadReadAfterEnd && (state.objectMode || chunk.length)) {
      this._writableState.readAfterEnd = false;
      clearedReadAfterEnd = true;
    }
    if (state.encoding && chunk instanceof Uint8Array) chunk = Buffer.from(chunk).toString(state.encoding);
    // A generic Duplex created and ended in the same turn still has
    // resume()'s flow job queued. Emitting data inline from its
    // finalizer would reach a data listener before the caller's
    // assignment (a TDZ for chained construction), so buffer the
    // chunk behind that pending flow job instead.
    const deferFlow = state.flowing && state.inDuplexHook && state.flowScheduled &&
      this._writableState && duplexKinds.get(this._writableState) === Duplex;
    if (deferFlow) {
      state.buffer.push(chunk);
      state.length += state.objectMode ? 1 : chunk.length;
    }
    else if (state.flowing && !state.buffer.length) {
      state.dataEmitted = true;
      this.emit("data", chunk);
    }
    else if (state.flowing) {
      // Flowing mode was activated between writes, but resume() only
      // scheduled the drain. Queue behind the buffered chunks and drain
      // them first so new output cannot overtake existing output.
      // If a drain is already running (a data listener wrote this
      // chunk reentrantly), leave it for that drain's loop instead of
      // recursing: the recursive drain would reach later listeners
      // before the in-flight chunk does.
      state.buffer.push(chunk);
      state.length += state.objectMode ? 1 : chunk.length;
      if (!state.flowRunning) flow(this);
    }
    else {
      state.buffer.push(chunk);
      state.length += state.objectMode ? 1 : chunk.length;
      if (state.inDuplexHook) {
        if (state.objectMode || chunk.length) {
          state.readableHookSeq = state.duplexHookSeq || 0;
          scheduleBufferedReadable(this, state, true);
        }
      } else {
        state.deliveringReadable = (state.deliveringReadable || 0) + 1;
        try { this.emit("readable"); } finally { state.deliveringReadable--; }
      }
    }
    // A read made by a listener during this delivery belongs to the
    // active write. Its marker must survive that write's callback,
    // unlike an empty read made before the output existed. A marker
    // that was absent, or that this push cleared, can only have been
    // recreated by that listener.
    const writable = this._writableState;
    if (writable?.drainedWhileFinalPending) {
      writable.drainedDeliveryId = deliveryId;
      writable.drainedCheckpointId = __asyncContext.inMicrotaskCheckpoint() ? __asyncContext.microtaskCheckpoint() : 0;
    }
    if ((!hadReadAfterEnd || clearedReadAfterEnd) && writable?.readAfterEnd && writable.active)
      writable.deliveredReadFor = writable.active;
    return state.length < state.highWaterMark;
  }

  read(size) {
    const state = this._readableState;
    state.readStarted = true;
    if (state.objectMode) {
      if (state.readableDispatch && size !== 0) state.readableDispatch.read = true;
      if (size === 0 || state.buffer.length === 0) {
        if (state.readableDispatch || state.deliveringReadable) maybeEndAfterRead(this, size, 0);
        else maybeEmitEnd(this, true);
        return null;
      }
      state.dataEmitted = true;
      state.length--;
      const value = state.buffer.shift();
      maybeEndAfterRead(this, size, 1);
      return value;
    }
    const requested = size == null ? undefined : Number(size);
    let wanted = requested ?? state.length;
    if (!Number.isInteger(wanted) || wanted < 0) throw new RangeError("The value of size is out of range");
    // A read can request more data even when the buffer is too short.
    if (state.readableDispatch && requested !== 0) state.readableDispatch.read = true;
    if (wanted === 0 || state.buffer.length === 0) {
      if (state.readableDispatch || state.deliveringReadable) maybeEndAfterRead(this, requested, 0);
      else maybeEmitEnd(this, true);
      return null;
    }
    if (state.length < wanted) {
      if (!state.ended) return null;
      wanted = state.length;
    }
    const chunks = [];
    let remaining = wanted;
    while (remaining > 0 && state.buffer.length) {
      const chunk = state.buffer[0];
      if (chunk.length <= remaining) { chunks.push(state.buffer.shift()); remaining -= chunk.length; }
      else { chunks.push(chunk.slice(0, remaining)); state.buffer[0] = chunk.slice(remaining); remaining = 0; }
    }
    state.dataEmitted = true;
    state.length -= wanted;
    const chunk = state.encoding ? chunks.join("") : Buffer.concat(chunks.map(value => Buffer.from(value)), wanted);
    maybeEndAfterRead(this, requested, wanted);
    return chunk;
  }

  setEncoding(enc) {
    this._readableState.encoding = String(enc).toLowerCase().replace("-", "");
    return this;
  }

  on(ev, fn) {
    const res = super.on(ev, fn);
    readableListenerAdded(this, ev);
    return res;
  }
  addListener(ev, fn) { return this.on(ev, fn); }
  once(ev, fn) {
    const res = super.once(ev, fn);
    readableListenerAdded(this, ev);
    return res;
  }
  prependListener(ev, fn) {
    const res = super.prependListener(ev, fn);
    if (ev === "readable" && this._readableState?.ended) readableListenerAdded(this, ev);
    return res;
  }
  prependOnceListener(ev, fn) {
    const res = super.prependOnceListener(ev, fn);
    if (ev === "readable" && this._readableState?.ended) readableListenerAdded(this, ev);
    return res;
  }

  removeListener(ev, fn) {
    const res = super.removeListener(ev, fn);
    if (ev === "readable") readableListenerRemoved(this);
    return res;
  }
  off(ev, fn) { return this.removeListener(ev, fn); }
  removeAllListeners(...args) {
    const res = super.removeAllListeners(...args);
    if (!args.length || args[0] === "readable") readableListenerRemoved(this);
    return res;
  }

  resume() {
    const state = this._readableState;
    if (state.flowing) return this;
    state.flowing = true;
    scheduleFlow(this);
    return this;
  }
  pause() {
    this._readableState.flowing = false;
    return this;
  }
  isPaused() { return this._readableState.flowing === false; }

  pipe(dest, opts = {}) {
    const resume = () => this.resume();
    this.on("data", (chunk) => {
      const ok = dest.write(chunk);
      if (ok === false && typeof this.pause === "function") {
        this.pause();
        dest.once("drain", resume);
      }
    });
    if (opts.end !== false) this.on("end", () => dest.end());
    this.on("error", (err) => {
      // Late upstream errors do not own a completed response or the
      // caller's unread output after the pipe has delivered EOF.
      if (dest._writableState?.finished && (http2CompatibilityDestinations.has(dest) ||
          (deliveredReadableEnds.has(this._readableState) && ownsWritableClose(dest._writableState)))) return;
      if (dest.destroy) dest.destroy(err);
    });
    if (dest.emit) dest.emit("pipe", this);
    return dest;
  }
  unpipe() { this.pause(); return this; }

  destroy(err) {
    const state = this._readableState;
    if (state.destroyed) return this;
    state.destroyed = true;
    if (err) { state.errored = err; if (this._writableState) this._writableState.errored = err; }
    this.readable = false;
    queueMicrotask(() => {
      if (err) this.emit("error", err);
      this.emit("close");
    });
    return this;
  }

  [Symbol.asyncIterator]() {
    const self = this;
    const queue = [];
    let done = false;
    let error = null;
    let pending = null;
    const settle = () => {
      if (!pending) return;
      if (error) { const p = pending; pending = null; p.reject(error); }
      else if (queue.length) { const p = pending; pending = null; p.resolve({ value: queue.shift(), done: false }); }
      else if (done) { const p = pending; pending = null; p.resolve({ value: undefined, done: true }); }
    };
    self.on("data", (c) => { queue.push(c); settle(); });
    self.on("end", () => { done = true; settle(); });
    self.on("error", (e) => { error = e; settle(); });
    return {
      next() {
        if (queue.length) return Promise.resolve({ value: queue.shift(), done: false });
        if (error) return Promise.reject(error);
        if (done) return Promise.resolve({ value: undefined, done: true });
        return new Promise((resolve, reject) => { pending = { resolve, reject }; });
      },
      return() { self.destroy(); return Promise.resolve({ value: undefined, done: true }); },
      [Symbol.asyncIterator]() { return this; },
    };
  }
});

// Outside ESM/promise jobs Node runs ticks before promises. Lumen drains
// jobs first, so a promise cannot extend a read registered outside them.
function expireInitialRead(writable, fromEOF = false) {
  const pending = writable?.initialRead;
  // Past the read tick, only descendants of the earlier submission qualify.
  if (pending?.onlyPreJobTicks && !__asyncContext.inPreJobTick())
    writable.initialRead = null;
  // onlyOrigin is set immediately before the check job is queued, so
  // any job running in a checkpoint before that check was queued
  // ahead of it. An EOF from such a job precedes the handoff and
  // must reach the read instead of expiring on tick ancestry alone.
  else if (pending?.onlyOrigin && __asyncContext.tickOrigin() !== writable.tickOrigin &&
           !(fromEOF && pending.beforeJobs && __asyncContext.inMicrotaskCheckpoint()))
    writable.initialRead = null;
  else if (pending && !pending.allowMicrotasks && (pending.tickPassed || __asyncContext.inMicrotaskCheckpoint()))
    writable.initialRead = null;
}

// A deferred write or finalizer may enqueue ticks that Node would have
// queued before subscription. A checkpoint can follow only the writes
// already submitted ahead of it. A later write cannot extend this read.
function scheduleInitialRead(stream, read, allowMicrotasks, afterEnd = false, queued = 0) {
  const writable = stream._writableState;
  const beforeJobs = allowMicrotasks && !!writable.tickOrigin?.beforeJobs;
  const pending = { read, allowMicrotasks, afterEnd, queued, beforeJobs };
  writable.initialRead = pending;
  const check = () => {
    // A write may have moved this same read behind its completion tick.
    // Keep the original subscription boundary for a later end() call.
    if (writable.initialRead?.read !== read) return;
    if (writable.initialRead !== pending && writable.ended) return;
    pending.allowMicrotasks = false;
    if (!stream._readableState.ended && writable.ended && writable.active &&
        !writable.active.dispatched && (afterEnd || "_final" in stream)) {
      pending.tickPassed = true;
      return;
    }
    // A job may subscribe before an earlier CommonJS tick has even
    // submitted end(). Only that tick queue may still supply the EOF.
    if (allowMicrotasks && !afterEnd && !beforeJobs && !pending.onlyPreJobTicks &&
        !stream._readableState.ended && (!writable.ended || writable.tickOrigin?.preJobTick)) {
      pending.onlyPreJobTicks = true;
      queueMicrotask(check);
      return;
    }
    writable.initialRead = null;
    read();
  };
  // Node drains the entire tick queue before a microtask can subscribe
  // to work submitted outside a checkpoint. Lumen drains jobs first.
  // A tick queued between submission and deferred dispatch is ahead
  // of the first stream tick in Lumen, but behind it in Node. Restore
  // that single FIFO position, not the entire chain of nested ticks.
  const displaced = writable.tickOrigin && __asyncContext.tickPrecedesDispatch(writable.tickOrigin);
  if (pending.beforeJobs || displaced) {
    process.nextTick(() => {
      if (writable.initialRead !== pending) return;
      if (stream._readableState.ended || (writable.active && !writable.active.dispatched))
        return check();
      pending.onlyOrigin = true;
      if (pending.beforeJobs) queueMicrotask(check);
      else process.nextTick(check);
    });
  } else process.nextTick(check);
}

function readableListenerRemoved(stream) {
  const state = stream._readableState;
  if (!state?.readableListening || state.destroyed || stream.listenerCount("readable")) return;
  // Replacing listeners within the same turn keeps the existing read.
  // Record the drop synchronously: a same-turn re-subscription must be
  // able to consume EOF even though the flag clears only on the tick.
  state.readableListeningDropped = true;
  process.nextTick(() => {
    if (!stream.listenerCount("readable")) {
      state.readableListening = false;
      state.readableListeningDropped = false;
    }
  });
}

function readableListenerAdded(stream, event) {
  if (event === "data" && stream._readableState.flowing !== false) stream.resume();
  const state = stream._readableState;
  if (event !== "readable" || state.destroyed || !autoClosingDuplex(stream)) return;
  if (!state.ended) {
    state.readableListeningDropped = false;
    // prependListener registers an observer without requesting a read.
    // Only the first activating subscription schedules the initial read.
    if (state.readableListening) return;
    state.readableListening = true;
    // A previous empty read is still waiting for data. Re-subscribing
    // can observe EOF from end() but must not request a second read.
    if (state.initialReadWaiting) return maybeEmitEnd(stream, true);
    // Output pushed before this subscription may already have spent
    // its notification with no listener attached. Wake the new
    // listener about the buffered data instead of waiting for a
    // later push whose EOF notification arrives too late for it.
    if (state.buffer.length) scheduleBufferedReadable(stream, state);
    const initialRead = () => {
      state.readStarted = true;
      if (!state.ended && !state.buffer.length) state.initialReadWaiting = true;
      if (!state.destroyed && state.ended && !state.endEmitted && !state.buffer.length)
        stream.read(0);
    };
    const writable = stream._writableState;
    // Only entries already queued at subscription can precede the read.
    const inJob = __asyncContext.inMicrotaskCheckpoint();
    const undispatched = writable.active && !writable.active.dispatched;
    const waiting = writable.pending.length - writable.pendingIndex;
    // A dispatched write normally owns the next tick. Its queued successors
    // precede a job only when the write started outside that checkpoint.
    const queued = undispatched ? waiting + 1 : (inJob && writable.tickOrigin?.beforeJobs ? waiting : 0);
    scheduleInitialRead(stream, initialRead, inJob, writable.ended && !writable.finished, queued);
    // A prepended observer may have been present before this first
    // activating listener. Keep its once wrapper and original receiver.
    if (writable.initialRead.beforeJobs && stream.listenerCount("readable") > 1)
      writable.initialRead.observers = stream.rawListeners("readable").slice(0, -1);
    return;
  }
  if (!state.buffer.length) {
    if (state.endEmitted || (state.readableListening && !state.readableListeningDropped)) return;
    queueMicrotask(() => {
      // resume() can queue end before this job runs. The readable
      // notification is still owed until end is actually delivered.
      if (state.destroyed || deliveredReadableEnds.has(state)) return;
      if (state.pendingEOF) {
        state.pendingEOF = false;
        stream.emit("readable");
      }
      state.readableListeningDropped = false;
      maybeEmitEnd(stream, true);
    });
    return;
  }
  // No more pushes can wake a late subscriber. Notify it asynchronously
  // unless another consumer drains or destroys the stream first.
  scheduleBufferedReadable(stream, state);
}

function scheduleBufferedReadable(stream, state, pushed = false, separateEOF = false) {
  if (state.readableScheduled && !separateEOF) return;
  if (state.readableScheduled && separateEOF && state.ended) { state.pendingEOFWake = true; return; }
  // During delivery, only a read followed by new data warrants another
  // notification. Re-arming once() must not replay the remaining bytes.
  // An EOF wake-up requested before the running handler reads is the
  // exception: retain it until that dispatch returns instead of
  // dropping the only chance to consume the EOF.
  if (state.readableDispatch && !(pushed && state.readableDispatch.read)) {
    if (separateEOF || (pushed && state.ended)) state.pendingEOFWake = true;
    return;
  }
  state.readableScheduled = true;
  queueMicrotask(() => {
    state.readableScheduled = false;
    // An explicit read can queue end before this job runs. Only actual
    // delivery cancels an outstanding EOF notification.
    if (state.destroyed || (!state.length && (!state.ended || deliveredReadableEnds.has(state)))) return;
    if (stream.listenerCount("readable") > 0)
      state.consumerDispatches = (state.consumerDispatches || 0) + 1;
    state.readableDispatch = { read: false };
    try {
      stream.emit("readable");
    } finally {
      const dispatchRead = state.readableDispatch?.read;
      state.readableDispatch = null;
      if (state.pendingEOFWake) {
        state.pendingEOFWake = false;
        scheduleBufferedReadable(stream, state, true, true);
      } else if (dispatchRead && (state.consumerDispatches || 0) === (state.eofBufferedDispatches || 0) + 1 &&
          state.ended && !state.length && !state.endEmitted &&
          !deliveredReadableEnds.has(state) && autoClosingDuplex(stream) &&
          stream.listenerCount("readable") > 0 && !stream._writableState?.initialRead) {
        // The handler read, but an exact-sized read leaves the buffered
        // EOF no notification to consume it. Wake once more for EOF.
        scheduleBufferedReadable(stream, state, true, true);
      }
    }
  });
}

function scheduleFlow(stream) {
  const state = stream._readableState;
  if (state.flowScheduled) return;
  state.flowScheduled = true;
  queueMicrotask(() => {
    state.flowScheduled = false;
    flow(stream);
  });
}

function flow(stream) {
  const state = stream._readableState;
  if (state.flowRunning) return;
  state.flowRunning = true;
  try {
    while (state.flowing && state.buffer.length) {
      const chunk = state.buffer.shift();
      state.length -= state.objectMode ? 1 : chunk.length;
      state.dataEmitted = true;
      stream.emit("data", chunk);
    }
  } finally {
    state.flowRunning = false;
  }
  maybeEmitEnd(stream);
}

// endEmitted is set before queueing the event. The actual delivery boundary
// matters to compatibility HTTP/2 pipeline teardown with a queued EOF.
const deliveredReadableEnds = new WeakSet();
// Brand the state created by the constructors. A proxy can forward the
// state without exposing its prototype or invoking reflection hooks.
const duplexKinds = new WeakMap();
function autoClosingDuplex(stream) {
  const state = stream._writableState;
  return state?.autoDestroy && ownsWritableClose(state);
}

// Reading exactly the requested amount leaves EOF for the next read.
function maybeEndAfterRead(stream, size, count) {
  if (count > 0 && size === count && autoClosingDuplex(stream)) return;
  // Draining the last chunk while _final is pending cannot use
  // readAfterEnd, which finalPending suppresses. Remember the drain
  // separately; push(null) may only consume it from a microtask job,
  // matching Node's flush ordering without crossing async work. A
  // finalizer that already called back leaves finishQueued behind,
  // which covers a drain delivered after its callback.
  const readable = stream._readableState;
  const writable = stream._writableState;
  const activeWrite = writable?.active;
  const inWriteDelivery = !!activeWrite && activeWrite.kind !== "finish" && activeWrite.dispatched &&
    !activeWrite.completed && (readable.deliveringReadable || readable.readableDispatch);
  if (writable && (count > 0 || writable.finalPending || writable.finishQueued || writable.finished || inWriteDelivery) &&
      !(writable.ended && !writable.finalPending && !writable.finishQueued && !writable.finished && !inWriteDelivery) &&
      !writable.destroyed && !readable.destroyed &&
      !readable.ended && !readable.buffer.length && autoClosingDuplex(stream)) {
    writable.drainedWhileFinalPending = true;
    // Seal with this invocation so only an EOF produced here can
    // consume the drain; later boundaries expire it by async id.
    writable.drainedDeliveryId = __asyncContext.invocationAsyncId();
    writable.drainedCheckpointId = __asyncContext.inMicrotaskCheckpoint() ? __asyncContext.microtaskCheckpoint() : 0;
  }
  maybeEmitEnd(stream, true);
}

function maybeEmitEnd(stream, consumed = false) {
  const state = stream._readableState;
  // An empty read after end() sees synchronous EOF in Node. Remember
  // it only across our deferred dispatch, never across user async work.
  if (consumed && !state.ended && !state.destroyed && !state.buffer.length && autoClosingDuplex(stream)) {
    const writable = stream._writableState;
    if (writable.ended && !writable.finished && !writable.finalPending)
      writable.readAfterEnd = true;
  }
  if (!state.destroyed && state.ended && !state.endEmitted && state.buffer.length === 0 &&
      (state.flowing !== false || (consumed && autoClosingDuplex(stream)))) {
    state.endEmitted = true;
    state.flowing = false;
    stream.readable = false;
    queueMicrotask(() => {
      // A clean destroy can follow an already-consumed EOF. An error
      // cancels the queued notification even if read(0) came first.
      if (state.destroyed && state.errored) return;
      deliveredReadableEnds.add(state);
      stream.emit("end");
      if (stream._writableState) maybeAutoDestroy(stream);
    });
  }
}

function Writable(opts) {
  if (!(this instanceof Writable)) return new Writable(opts);
  if (opts === undefined) opts = {};
  Stream.call(this);
  this._writableState = writableState(this, opts);
  this.writable = true;
  if (typeof opts.write === "function") this._write = opts.write;
  if (typeof opts.writev === "function") this._writev = opts.writev;
  if (typeof opts.final === "function") this._final = opts.final;
  if (typeof opts.destroy === "function") this._destroy = opts.destroy;
}
defineMethods(Writable, class extends Stream {
  _write(chunk, encoding, cb) { cb(); }
  _destroy(error, cb) { cb(error); }

  _destroyedWriteError() { return destroyedWriteError(this._writableState); }

  write(chunk, encoding, cb) {
    if (typeof encoding === "function") { cb = encoding; encoding = null; }
    const state = this._writableState;
    // Validate the chunk before checking terminal state or mutating the queue.
    // Null is reserved for end-of-stream even for object-mode writers.
    if (chunk === null) {
      throw Object.assign(new TypeError("May not write null values to stream"), { code: "ERR_STREAM_NULL_VALUES" });
    }
    if (!state.objectMode && typeof chunk !== "string" && !ArrayBuffer.isView(chunk)) {
      throw Object.assign(new TypeError(`The "chunk" argument must be of type string or an instance of Buffer, TypedArray, or DataView. Received ${describeReceived(chunk)}`), { code: "ERR_INVALID_ARG_TYPE" });
    }
    if (state.cancelFileWrites && state.destroyed) {
      if (cb) queueMicrotask(() => cb(destroyedWriteError(state)));
      return false;
    }
    if (state.ended) {
      writeAfterEnd(this, cb);
      return false;
    }
    if (state.cancelDestroyedWrites) {
      if (cb) queueMicrotask(() => cb(destroyedOperationError("write")));
      return false;
    }
    if (state.syncWriteError && !state.active && !state.destroyed) {
      if (cb) queueMicrotask(() => cb(state.syncWriteError));
      return false;
    }
    if (state.writeFailed && !state.active) {
      if (cb) queueMicrotask(() => cb(state.errored));
      return false;
    }
    if (!state.objectMode) {
      const decode = typeof chunk === "string" && state.decodeStrings;
      if (!encoding) encoding = state.defaultEncoding;
      else if (decode || encoding !== "buffer") checkedEncoding(encoding);
      if (decode) {
        chunk = Buffer.from(chunk, encoding);
      } else if (ArrayBuffer.isView(chunk) && !Buffer.isBuffer(chunk)) {
        chunk = _uint8ArrayToBuffer(chunk);
      }
      if (Buffer.isBuffer(chunk)) encoding = "buffer";
    }
    const length = state.objectMode ? 1 : (chunk && chunk.length !== undefined ? chunk.length : Buffer.byteLength(String(chunk), encoding || "utf8"));
    state.length += length;
    const entry = { kind: "write", chunk, encoding, cb, length };
    const admission = http2WriteAdmissions.get(state);
    if (admission) entry.admission = admission.next++;
    if (state.corked) state.corkBuffer.push(entry); else queueWrite(this, entry);
    if (state.destroyed || state.writeFailed || state.syncWriteError) return false;
    // A hook can complete synchronously even with highWaterMark: 0.
    if (entry.dispatched && state.length === 0) return true;
    if ((state.length || !entry.dispatched) && state.length >= state.highWaterMark) state.needDrain = true;
    return !state.needDrain;
  }

  _queueBatch(entries) {
    if (entries.length > 1 && typeof this._writev === "function") {
      const length = entries.reduce((sum, item) => sum + item.length, 0);
      queueWrite(this, { kind: "batch", batch: entries, length });
      return;
    }
    // Admit the whole cork buffer before dispatching its first hook,
    // so a write reentered from that hook queues behind the entries
    // that were submitted before it instead of overtaking them.
    const state = this._writableState;
    const running = !!state.active;
    for (const entry of entries) queueWrite(this, entry, true);
    if (!running && entries.length) {
      const first = takePendingEntry(state);
      if (first) startWrite(this, state, first);
    }
  }

  end(chunk, encoding, cb) {
    if (typeof chunk === "function") { cb = chunk; chunk = null; }
    else if (typeof encoding === "function") { cb = encoding; encoding = null; }
    const state = this._writableState;
    if (state.cancelFileWrites && state.destroyed) {
      if (cb) queueMicrotask(() => cb(destroyedWriteError(state)));
      return this;
    }
    if (state.ended && chunk != null) {
      // Node rejects the chunk and hands the same error to this callback.
      const error = writeAfterEnd(this);
      if (cb) queueMicrotask(() => cb(error));
      return this;
    }
    if (!state.cancelDestroyedWrites && !state.writeFailed && chunk != null) this.write(chunk, encoding);
    // A transform can destroy itself inside write(). On clean destruction
    // a pending write callback still owns the next notification turn.
    if (state.cancelDestroyedWrites && !state.finished) {
      if (cb && chunk == null && state.afterWrite && !state.active && !state.errored && !state.finishQueued)
        state.afterWrite.push(cb);
      else if (cb) queueMicrotask(() => cb(destroyedOperationError("end")));
      if (chunk == null && !state.writeFailed) state.ended = true;
      return this;
    }
    if (state.syncWriteError && !state.active && !state.destroyed) {
      if (cb) queueMicrotask(() => cb(state.syncWriteError));
      return this;
    }
    if (state.writeFailed) {
      if (cb && state.active) state.endCallbacks.push(cb);
      else if (cb) queueMicrotask(() => cb(state.errored));
      return this;
    }
    if (state.ended) {
      if (cb && state.finished) {
        const error = Object.assign(new Error("Cannot call end after a stream was finished"), {
          code: "ERR_STREAM_ALREADY_FINISHED",
        });
        queueMicrotask(() => cb(error));
      } else if (cb && state.finalError) {
        const error = state.finalError;
        queueMicrotask(() => cb(error));
      } else if (cb) {
        state.endCallbacks.push(cb);
      }
      return this;
    }
    expireInitialRead(state);
    state.ended = true;
    // Remember actual drainage. Canceling the queue also zeros length.
    state.endDrained = state.length === 0;
    if (cb) state.endCallbacks.push(cb);
    if (state.corked) { state.corked = 0; const entries = state.corkBuffer.splice(0); this._queueBatch(entries); }
    // Wait for all queued writes to drain, then run _final (e.g. close the child's stdin).
    // Every end() callback settles together, before 'finish'.
    const settle = error => settleEndCallbacks(state, error);
    let inEnd = true;
    const entry = { kind: "finish", cb: settle, finishTick: false, hasFinal: undefined, finalHook: null, finish: (inline = false) => {
      if (state.finished || finishCanceled(state)) {
        state.finishScheduled = null;
        return;
      }
      let finalError;
      // Deferred plain-writable finalizers keep the finish checkpoint
      // for automatic destruction only: finish itself stays in order,
      // but a destroy(error) queued by the hook after cb() must win
      // over the clean auto-destroy.
      const deferDestroy = !inline && (entry.hasFinal ?? typeof this._final === "function");
      const done = () => {
        if (state.finished || (finishCanceled(state) && !state.finishQueued)) return;
        state.finishQueued = false;
        state.finished = true;
        if (state.afterFinish) {
          queueMicrotask(state.afterFinish);
          state.afterFinish = null;
        }
        // A finish queued before subscription can supply EOF synchronously
        // in an end callback or finish listener, but not in a later promise.
        const pending = state.initialRead;
        if (pending) pending.allowMicrotasks = pending.afterEnd;
        // end callbacks and finish listeners run inside the final
        // callback here. Their EOF is later than a same-turn read.
        const awaitingEOF = state.readAfterEnd && !this._readableState.ended;
        const successful = !finalError && !(entry.deferPendingAtFinish && state.destroyed);
        if (finalError) queueMicrotask(() => settle(finalError));
        else if (entry.deferPendingAtFinish && state.destroyed)
          settle(state.errored ?? destroyedOperationError("end"));
        else {
          // Queue deferred destruction ahead of jobs submitted by end
          // callbacks and finish listeners; jobs the finalizer queued
          // earlier still run first. A throwing end callback cancels
          // the queued cleanup, as the throw preempts it on the stack.
          let cleanupCanceled = false;
          if (deferDestroy) queueMicrotask(() => { if (!cleanupCanceled) maybeAutoDestroy(this); });
          try { settle(null); } catch (err) { cleanupCanceled = true; throw err; }
        }
        if (deferDestroy && !successful) queueMicrotask(() => maybeAutoDestroy(this));
        this.emit("finish");
        if (awaitingEOF && this._readableState.ended) state.readAfterEnd = false;
        if (pending) pending.allowMicrotasks = false;
        if (pending?.tickPassed && state.initialRead === pending) {
          state.initialRead = null;
          pending.read();
        }
        if (!deferDestroy) maybeAutoDestroy(this);
      };
      const deliverFinish = () => {
        if (ownsWritableClose(state)) state.finishScheduled = entry;
        try { done(); } finally { state.finishScheduled = null; }
      };
      if (!(entry.hasFinal ?? this._final)) {
        if (state.readAfterEnd) finishDeferredRead(this, state);
        if (!inline) {
          if (entry.asyncOrigin && (__asyncContext.inMicrotaskCheckpoint() || __asyncContext.executionAsyncId() > 1)) {
            state.finalPending = true;
            process.nextTick(() => { state.finalPending = false; deliverFinish(); });
            return;
          }
          return deliverFinish();
        }
        state.finalPending = true;
        const runFinish = () => { state.finalPending = false; deliverFinish(); };
        if (entry.asyncOrigin) {
          // An async write completion committed finish ahead of jobs the
          // hook queued during that completion; let them run first.
          if (__asyncContext.inMicrotaskCheckpoint() || __asyncContext.executionAsyncId() > 1) process.nextTick(runFinish);
          else queueMicrotask(runFinish);
        } else queueMicrotask(() => { state.finalPending = false; done(); });
        return;
      }
      // Only deferred dispatch needs to restore the finalizer's position.
      // An inline flush already enqueues its ticks in submission order.
      const pending = inline ? null : state.initialRead;
      if (pending?.afterEnd) state.initialRead = null;
      // The finish entry has left the queue, but _final still owns a
      // callback. Cancellation suppresses finish, not callback retirement.
      state.finalPending = true;
      state.finishScheduled = null;
      const failFinal = err => {
        state.finalError = err;
        if (state.cancelFileWrites) { this.destroy(err); settle(err); }
        else {
          state.errored = err;
          settle(err);
          if (state.autoDestroy && usesGenericDestroy(state)) this.destroy(err);
          else this.emit("error", err);
        }
      };
      const inlineWritable = inline && !state.tickOrigin;
      let inHook = true;
      const finalCallback = err => {
        if (!state.finalPending) {
          if (err) this.destroy(err);
          return;
        }
        state.finalPending = false;
        // The flush callback is where a microtask-only drain expires:
        // outside a job checkpoint it must not reach a later EOF.
        if (!__asyncContext.inMicrotaskCheckpoint() &&
            (!state.drainedDeliveryId || state.drainedDeliveryId !== __asyncContext.invocationAsyncId()) &&
            (!state.drainedCheckpointId || state.drainedCheckpointId !== __asyncContext.microtaskCheckpoint())) {
          state.drainedWhileFinalPending = false;
          state.drainedDeliveryId = 0;
          state.drainedCheckpointId = 0;
        }
        if (finishCanceled(state)) return;
        // Transports such as net.Socket check finished immediately after
        // calling back to decide whether the native handle can close.
        if (!ownsWritableClose(state)) return err ? failFinal(err) : done();
        if (err) {
          // A queued hook can run inline with write completion long after
          // end() returned. Its accepted callbacks already own the error.
          if (!inEnd || !inHook) return failFinal(err);
          // The failed hook owns the error and all accepted end callbacks.
          // Claim destruction before returning to user code. Only delivery
          // waits until end() returns.
          const ends = state.endCallbacks.splice(0);
          state.errored = err;
          state.finalError = err;
          if (state.autoDestroy && usesGenericDestroy(state)) this.destroy(err);
          else queueMicrotask(() => this.emit("error", err));
          queueMicrotask(() => { for (const callback of ends) callback(err); });
        } else {
          // Commit finish now, but let the hook return before automatic
          // destruction can preempt a subsequent destroy(error).
          state.finishQueued = true;
          entry.deferPendingAtFinish = state.deferPending > 0 || state.deferExecuting > 0;
          // A plain writer can reserve its finish position at callback
          // time. It has no remaining readable output to coordinate.
          if (inlineWritable) {
            entry.finishTick = __asyncContext.inMicrotaskCheckpoint();
            // Join the tick queue behind ticks the hook already queued
            // when completing from a macrotask; a microtask would drain
            // ahead of them there. Module-level completion (async id 1)
            // keeps the microtask checkpoint behavior.
            if (entry.finishTick || __asyncContext.executionAsyncId() > 1)
              process.nextTick(deliverFinish);
            else queueMicrotask(deliverFinish);
          } else if (!inHook) process.nextTick(done);
        }
      };
      try {
        const invoke = () => entry.finalHook
          ? applyFinal(entry.finalHook, this, [finalCallback])
          : this._final(finalCallback);
        if (inline && state.tickOrigin) runDuplexHook(this, state.tickOrigin, invoke);
        else if (state.tickOrigin) __asyncContext.withTickOrigin(state.tickOrigin, invoke);
        else invoke();
      } catch (error) {
        // A throw after success belongs to the hook. Preserve exceptions
        // thrown by listeners during synchronous failure delivery.
        if (!inEnd && !state.finalPending && !state.finishQueued) throw error;
        finalCallback(error);
      } finally {
        inHook = false;
        // A delivery read recorded before finalization began must not
        // be dropped while a microtask-only flush is still pending.
        // Transfer it to the drained marker, whose consumption and
        // expiry already live at push(null) and finalCallback.
        if (state.readAfterEnd && state.finalPending && !this._readableState?.ended) {
          state.drainedWhileFinalPending = true;
          state.drainedCheckpointId = __asyncContext.inMicrotaskCheckpoint() ? __asyncContext.microtaskCheckpoint() : 0;
          state.readAfterEnd = false;
        } else if (state.readAfterEnd) finishDeferredRead(this, state);
      }
      if (state.finishQueued) {
        // Without a pending write, end(callback) observes destruction
        // inside _final before it can register its completion callback.
        if (state.destroyed && !state.endWaitedForWrite) finalError = state.errored;
        // Deferred hooks already run off the caller's stack. In a promise
        // checkpoint, an open reader can still read before the finish tick.
        if (inlineWritable) return;
        if (!inline) done();
        else if (!state.tickOrigin?.beforeJobs && !this._readableState.ended && !state.destroyed)
          process.nextTick(done);
        else queueMicrotask(done);
      }
      if (pending?.afterEnd && !state.destroyed && !state.initialRead)
        scheduleInitialRead(this, pending.read, pending.allowMicrotasks);
    } };
    queueWrite(this, entry);
    inEnd = false;
    return this;
  }

  cork() { this._writableState.corked++; }
  uncork() {
    const state = this._writableState;
    if (state.corked) state.corked--;
    if (!state.corked && state.corkBuffer.length) this._queueBatch(state.corkBuffer.splice(0));
  }
  setDefaultEncoding(encoding) {
    this._writableState.defaultEncoding = checkedEncoding(encoding).toLowerCase();
    return this;
  }
  get writableCorked() { return this._writableState.corked; }
  get writable() {
    const state = this._writableState;
    return !!state && state.writable && !state.ended && !state.finished && !state.destroyed && !state.errored;
  }
  set writable(value) { this._writableState.writable = !!value; }
  get writableEnded() { return this._writableState.ended; }
  get writableFinished() { return this._writableState.finished; }
  get writableLength() { return this._writableState.length; }
  get writableHighWaterMark() { return this._writableState.highWaterMark; }
  get writableObjectMode() { return this._writableState.objectMode; }
  get destroyed() { return this._writableState?.destroyed ?? false; }
  set destroyed(value) {
    if (this._writableState) this._writableState.destroyed = !!value;
    if (this._readableState) this._readableState.destroyed = !!value;
  }
  get closed() { return this._writableState?.closed ?? false; }
  get errored() { return this._writableState?.errored ?? null; }

  destroy(err) {
    return destroyWritable(this, err);
  }
});

function settleEndCallbacks(state, error) {
  for (const callback of state.endCallbacks.splice(0)) callback(error);
}

function finishCanceled(state) {
  return state.destroyed && (state.cancelDestroyedWrites || state.cancelFileWrites || state.cancelHttp2Writes);
}

function usesGenericDestroy(state) {
  return !transportWritableStates.has(state);
}

// File streams and transports own their close operation. For generic Duplex
// streams the second event to be delivered completes the stream.
function ownsWritableClose(state) {
  return !state.cancelFileWrites && usesGenericDestroy(state);
}

function maybeAutoDestroy(stream) {
  const state = stream._writableState;
  if (!state.finished || state.destroyed || !state.autoDestroy || !ownsWritableClose(state)) return;
  if (stream._readableState && !deliveredReadableEnds.has(stream._readableState)) return;
  stream.destroy();
}

function destroyWritable(stream, error) {
  const state = stream._writableState;
  if (state.destroyed) return stream;
  state.destroyed = true;
  if (error && !state.writeFailed) state.errored = error;
  const readable = stream._readableState;
  if (readable) {
    readable.destroyed = true;
    if (error && !state.writeFailed) readable.errored = error;
    stream.readable = false;
  }
  stream.writable = false;
  if (state.cancelFileWrites) {
    queueMicrotask(() => finishFileDestroy(stream, state, error));
    return stream;
  }
  // The buffered HTTP/1 server bridge still needs its finalizer to produce a response.
  if (!stream._served) {
    state.cancelDestroyedWrites = true;
    // A write handed to the implementation owns its callback until it completes.
    if (!state.active?.dispatched || state.active.kind === "finish") cancelPendingWrites(state);
  }
  state.destroyResource?.();
  const complete = err => {
    if (state.closed) return;
    if (err && !state.errored) {
      state.errored = err;
      if (readable) readable.errored = err;
    }
    state.closed = true;
    const notify = () => {
      if (err) stream.emit("error", err);
      if (state.emitClose) stream.emit("close");
      state.finishedRechecks?.forEach(recheck => recheck());
    };
    // A committed finish precedes the destroy hook's error and close.
    if (state.finishQueued) state.afterFinish = notify;
    // A synchronous automatic close belongs to the same tick queue as finish.
    else if (state.finished && state.finishScheduled?.finishTick) process.nextTick(notify);
    else queueMicrotask(notify);
  };
  try { stream._destroy(error || null, complete); }
  catch (err) { complete(err); }
  return stream;
}

function writeAfterEnd(stream, cb) {
  const state = stream._writableState;
  const readable = stream._readableState;
  const error = Object.assign(new Error("write after end"), { code: "ERR_STREAM_WRITE_AFTER_END" });
  if (cb) queueMicrotask(() => cb(error));
  // Node emits 'error' once and never on a destroyed stream. Its autoDestroy also
  // destroys a finished stream, unless the readable side has not ended.
  const destroyed = state.destroyed || readable?.destroyed ||
    (state.autoDestroy && state.finished && (!readable || readable.endEmitted));
  if (!destroyed && !state.writeFailed && !state.writeAfterEndEmitted) {
    state.writeAfterEndEmitted = true;
    state.errored = error;
    if (state.autoDestroy && usesGenericDestroy(state)) {
      stream.destroy(error);
    } else queueMicrotask(() => stream.emit("error", error));
  }
  return error;
}

function destroyedOperationError(operation) {
  return Object.assign(new Error(`Cannot call ${operation} after a stream was destroyed`), {
    code: "ERR_STREAM_DESTROYED",
  });
}

function destroyedWriteError(state) {
  return state.errored || destroyedOperationError("write");
}

function takePendingWrites(state) {
  const entries = (state.active ? [state.active] : [])
    .concat(state.pending.slice(state.pendingIndex), state.corkBuffer);
  state.active = null;
  state.pending = [];
  state.pendingIndex = 0;
  state.corkBuffer = [];
  state.corked = 0;
  state.length = 0;
  state.needDrain = false;
  return entries;
}

function settlePendingWrites(state, notify) {
  let canceled = 0;
  for (const entry of takePendingWrites(state)) {
    if (entry.kind === "finish") { state.finishCanceledQueued = true; continue; } // End callbacks can outlive the finish entry.
    for (const write of entry.kind === "batch" ? entry.batch : [entry]) {
      canceled++;
      const cb = write.cb;
      write.cb = null;
      if (cb) notify(cb);
    }
  }
  return canceled;
}

function cancelPendingWrites(state) {
  const writeError = destroyedWriteError(state);
  const endError = state.errored || destroyedOperationError("end");
  // Keep queued cancellation visible until the canceled writes
  // retire, so a late finished() observer cannot settle ahead of
  // teardown. The decrement job queues behind every cancel callback.
  const notify = cb => queueMicrotask(() => cb(writeError));
  const canceled = settlePendingWrites(state, notify);
  if (canceled) {
    state.cancelPending += canceled;
    queueMicrotask(() => { state.cancelPending -= canceled; });
  }
  // Callbacks parked behind a queued finish retire here when
  // cancellation bypasses the gate that would otherwise drain them.
  const parked = state.finishAfterCbs;
  if (parked?.length) {
    state.finishAfterCbs = null;
    const parkedCount = state.finishAfterPending || 0;
    state.finishAfterPending = 0;
    queueMicrotask(() => {
      state.deferPending -= parkedCount;
      state.deferExecuting = (state.deferExecuting || 0) + 1;
      try { for (const [cb, cbErr] of parked) if (cb) cb(cbErr); }
      finally { state.deferExecuting--; }
    });
  }
  if (state.finishQueued) return;
  for (const cb of state.endCallbacks.splice(0)) {
    state.cancelPending++;
    queueMicrotask(() => {
      try { cb(endError); } finally { state.cancelPending--; }
    });
  }
}

// File streams keep ownership of canceled callbacks until pending I/O settles.
async function finishFileDestroy(stream, state, originalError) {
  const entries = takePendingWrites(state);

  let terminalError = originalError;
  try { await stream._closeOwnedFd(); }
  catch (closeError) { terminalError = terminalError || closeError; }
  if (terminalError) state.errored = terminalError;
  state.closed = true;
  const canceled = destroyedWriteError(state);
  const rejectCallback = (entry) => {
    const cb = entry.cb;
    entry.cb = null;
    if (cb) queueMicrotask(() => cb(canceled));
  };
  for (const entry of entries) {
    if (entry.kind === "batch") entry.batch.forEach(rejectCallback);
    else rejectCallback(entry);
  }
  // During asynchronous _final the finish entry has already left the queue.
  if (state.endCallbacks.length) queueMicrotask(() => settleEndCallbacks(state, canceled));
  queueMicrotask(() => {
    try { if (terminalError) stream.emit("error", terminalError); }
    finally { stream.emit("close"); }
  });
}

function checkedEncoding(encoding) {
  if (!Buffer.isEncoding(encoding)) {
    throw Object.assign(new TypeError(`Unknown encoding: ${encoding}`), { code: "ERR_UNKNOWN_ENCODING" });
  }
  return encoding;
}

function writableState(stream, opts) {
  const objectMode = !!(opts.objectMode || opts.writableObjectMode);
  const state = { writable: true, ended: false, finished: false, destroyed: false, closed: false, corked: 0, corkBuffer: [], errored: null, finalError: null, active: null, pending: [], pendingIndex: 0, cancelPending: 0, deferPending: 0, objectMode, highWaterMark: opts.highWaterMark === undefined ? getDefaultHighWaterMark(objectMode) : Number(opts.highWaterMark), length: 0, needDrain: false, endCallbacks: [], autoDestroy: opts.autoDestroy !== false, emitClose: opts.emitClose !== false };
  state.decodeStrings = opts.decodeStrings !== false;
  state.defaultEncoding = opts.defaultEncoding ? checkedEncoding(opts.defaultEncoding) : "utf8";
  // Only the completion callback must be distinct for each write. A late
  // callback for an earlier write must not complete the current one.
  state.dispatch = () => {
    const entry = state.active;
    // Destruction may have canceled a finish before its first dispatch.
    if (!entry) state.finishScheduled = null;
    if (entry && !finishCanceled(state)) {
      if (state.tickOrigin) __asyncContext.withTickOrigin(state.tickOrigin, () => dispatchWrite(stream, entry));
      else dispatchWrite(stream, entry);
    }
    const pending = state.initialRead;
    if (!pending) return;
    if (pending.queued && entry && entry.kind !== "finish") {
      pending.queued--;
      if (state.active === entry && entry.dispatched) {
        const earlier = pending.beforeJobs && !!entry.tickOrigin?.beforeJobs;
        // A pre-job tick chain can run through the rest of this snapshot.
        // Otherwise only the current write can precede the read.
        if (earlier) scheduleInitialRead(stream, pending.read, true, pending.afterEnd, pending.queued);
        else scheduleInitialRead(stream, pending.read, pending.allowMicrotasks);
        return;
      }
    }
    if (pending.allowMicrotasks) return;
    // A held write outlives the read. A queued finalizer can still push
    // synchronous EOF, so run the read immediately behind that finalizer.
    if (state.active?.dispatched) state.initialRead = null;
    // After a write consumes the read tick, the finalizer cannot claim
    // a further tick unless it belongs to a pre-checkpoint submission.
    else if (entry?.kind === "finish" && "_final" in stream &&
             (!pending.afterEnd || (pending.tickPassed && !state.tickOrigin?.beforeJobs))) {
      queueMicrotask(pending.read);
      state.initialRead = null;
    }
  };
  state.drain = () => {
    if (!state.destroyed && !state.syncWriteError) stream.emit("drain");
  };
  return state;
}
function takePendingEntry(state) {
  const pending = state.pending;
  if (!pending.length) return null;
  const next = pending[state.pendingIndex];
  pending[state.pendingIndex++] = undefined;
  // Compact in batches so long queues cost linear time overall.
  if (state.pendingIndex === pending.length) {
    pending.length = state.pendingIndex = 0;
  } else if (state.pendingIndex >= 64 && state.pendingIndex * 2 >= pending.length) {
    state.pending = pending.slice(state.pendingIndex);
    state.pendingIndex = 0;
  }
  return next;
}

// Only one write may run at a time. Ordinary writers defer dispatch.
// Inline transforms defer their callbacks until write() reports pressure.
function queueWrite(stream, entry, admitOnly = false) {
  const state = stream._writableState;
  // Capture submission order before deferred dispatch. A later end()
  // may be in a different checkpoint from the write it waits for.
  if (duplexKinds.has(state) && (!stream._readableState.disabled || entry.kind !== "finish") &&
      (autoClosingDuplex(stream) || (!state.autoDestroy && ownsWritableClose(state))))
    entry.tickOrigin = __asyncContext.captureTickOrigin();
  if (state.active || admitOnly) {
    state.pending.push(entry);
    return;
  }
  // Enter idle user finalizers in submission order. Only the hook can
  // establish whether its callback is still outstanding after end().
  // Native writers keep deferred dispatch for both writes and finish.
  if (entry.kind === "finish" && (entry.tickOrigin && inlineDuplexWrite(state) ||
      !duplexKinds.has(state) && ownsWritableClose(state) && !state.destroyResource)) {
    const duplex = duplexKinds.get(state) === Duplex;
    // Reuse this lookup when running the hook. A getter must not be
    // consulted an extra time just to decide when to dispatch.
    const final = stream._final;
    entry.hasFinal = typeof final === "function";
    const ready = (duplex && stream._readableState.ended) ||
      (entry.hasFinal && (final !== Transform.prototype._final || "_flush" in stream));
    if (ready) {
      state.tickOrigin = entry.tickOrigin;
      entry.finish(true);
      return;
    }
  }
  // An idle finish submitted by a job follows that checkpoint. A
  // finish already waiting for a write inherits its dispatch instead.
  if (entry.kind === "finish") entry.finishTick = __asyncContext.inMicrotaskCheckpoint();
  startWrite(stream, state, entry);
}

function inlineDuplexWrite(state) {
  const kind = duplexKinds.get(state);
  return kind === Transform || (kind === Duplex && !state.destroyResource);
}

function startWrite(stream, state, entry, origin = entry.tickOrigin) {
  // Invoke duplex writes in submission order. Deferring the hook lets a
  // later subscription overtake jobs it queues. Drain synchronous successors
  // iteratively, stopping at an async write or a new checkpoint.
  while (entry) {
    // A queued finish owns its callback until it retires or hands
    // ownership to the finalizer, even when active has been cleared.
    if (entry.kind === "finish" && ownsWritableClose(state)) {
      if (entry.hasFinal === undefined) {
        // Keep the selected method and receiver together across dispatch.
        entry.hasFinal = typeof stream._final === "function";
        if (entry.hasFinal) entry.finalHook = stream._final;
      }
      if (!entry.hasFinal || entry.finalHook) state.finishScheduled = entry;
      if (!entry.hasFinal && entry.finishTick) {
        state.tickOrigin = entry.tickOrigin;
        process.nextTick(entry.finish);
        return;
      }
    }
    state.active = entry;
    state.tickOrigin = entry.tickOrigin;
    // Transports and file writers keep deferred dispatch. Duplex writes
    // defer unless inline in the current checkpoint. Idle plain writers
    // enter their hook before write() returns.
    if (entry.kind === "finish" || state.cancelFileWrites || state.deferWriteDispatch ||
        (duplexKinds.has(state) && (!origin || origin.beforeJobs !== entry.tickOrigin?.beforeJobs ||
            !inlineDuplexWrite(state)))) {
      entry.deferredDispatch = true;
      queueMicrotask(state.dispatch);
      return;
    }
    if (state.initialRead?.queued) state.initialRead.queued--;
    entry = duplexKinds.has(state)
      ? runDuplexHook(stream, entry.tickOrigin, () => dispatchWrite(stream, entry, true))
      : dispatchWrite(stream, entry, true);
  }
}

// Submit user hooks in order without delivering readable on the caller's
// stack. Nested hooks must restore the enclosing notification boundary.
function runDuplexHook(stream, origin, hook) {
  const readable = stream._readableState;
  const previous = readable.inDuplexHook;
  const previousSeq = readable.duplexHookSeq;
  readable.inDuplexHook = true;
  // Every hook invocation gets a fresh sequence from a monotonic
  // counter; restoring the enclosing sequence on exit keeps nested
  // hooks distinguishable from the hook that contains them.
  readable.duplexHookSeq = (readable.duplexHookCounter = (readable.duplexHookCounter || 0) + 1);
  try {
    return __asyncContext.withTickOrigin(origin, hook);
  } finally {
    readable.inDuplexHook = previous;
    readable.duplexHookSeq = previousSeq;
  }
}

function dispatchWrite(stream, entry, inline = false) {
  const state = stream._writableState;
  // A transport may dispatch the active entry early before resetting. Its
  // already queued dispatch microtask must not submit that entry again.
  if (entry.dispatched) return;
  entry.dispatched = true;
  const frameDeferredDispatch = entry.deferredDispatch;
  const frameAsyncOrigin = entry.asyncOrigin;
  if (entry.kind === "finish") {
    // Let drain notifications queued by the last write run before finish. File
    // writers retain the entry until then so cancellation can settle its callback.
    if (state.cancelFileWrites) {
      queueMicrotask(() => {
        if (state.destroyed) return;
        state.active = null;
        entry.finish();
      });
    } else {
      state.active = null;
      queueMicrotask(entry.finish);
    }
    return;
  }
  let synchronous = true;
  let successor;
  let completed = false;
  let finishHeldCbs = null;
  let finishHeldErr = null;
  const done = err => {
    if (!entry) return;
    if (!synchronous) {
      // Even a synchronous failure of a later queued write is now
      // after end() committed the writable side.
      if (state.ended) state.endWaitedForWrite = true;
      // Deferring pressure accounting does not make the transform async.
      // A read made during this write's own output delivery is exempt:
      // it arrived with the data, not before it, and must reach EOF.
      if (state.readAfterEnd && !entry.pressureDeferred && state.deliveredReadFor !== entry)
        state.readAfterEnd = false;
      if (state.deliveredReadFor === entry) state.deliveredReadFor = null;
      expireInitialRead(state);
    }
    // A writer can retain its callback. Drop the chunk as soon as it completes.
    const current = entry;
    entry = null;
    if (err && !state.destroyed && ownsWritableClose(state)) {
      if (inline && synchronous && !state.cancelDestroyedWrites) {
        // Account for a synchronous failure before returning from write(),
        // but retain the active entry until its callback and buffered
        // failures settle.
        state.writeFailed = true;
        state.syncWriteError = state.errored = err;
        if (stream._readableState) stream._readableState.errored = err;
        if (!state.endWaitedForWrite) state.ended = false;
        current.completed = true;
        for (const item of current.batch || [current]) state.length -= item.length;
        state.needDrain = false;
        queueMicrotask(() => settleSynchronousWriteError(stream, state, err));
      } else {
        failWriteQueue(stream, err, synchronous && !state.endWaitedForWrite, synchronous);
      }
      return;
    }
    // An asynchronously completed direct write notifies its caller after
    // the successor hook has started, but still synchronously.
    const deferToAdvance = inline && !synchronous;
    const direct = inline || !synchronous || frameDeferredDispatch;
    // A synchronously completed write notifies its caller after the hook
    // returns, however it was dispatched. Transport cancel modes keep
    // their synchronous settlement branches.
    const deferSync = synchronous && !state.cancelFileWrites;
    // A finish queued reentrantly before cb() must wait for this write's
    // deferred callback so a destroy there can still cancel it. Earlier
    // synchronous completions still awaiting their callbacks, and
    // dispatches nested inside another write's advance(), have already
    // committed the finish in Node and keep the immediate path.
    const nextPeek = state.pendingIndex < state.pending.length
      ? state.pending[state.pendingIndex] : state.corkBuffer[0];
    const holdForFinish = inline && synchronous && deferSync && !state.cancelDestroyedWrites &&
      state.deferPending === 0 && !state.deferExecuting && !state.advanceDepth && nextPeek?.kind === "finish";
    // A nested dispatch inside an outer write's advance(): the outer
    // frame still owes its deferred callbacks, and Node settles the
    // finish only after those run (but before this write's own callback).
    const finishAfterOuter = inline && synchronous && deferSync && !state.cancelDestroyedWrites &&
      (state.outerDeferredOwed > 0 || state.deferPending > 0 || state.deferExecuting > 0) && nextPeek?.kind === "finish";
    let deferredCbs = null;
    const takeCb = item => { const cb = item.cb; item.cb = null; return cb; };
    if (current.kind === "batch") {
      // The batch is complete before any item callback runs.
      current.completed = true;
      if (deferToAdvance) deferredCbs = current.batch.map(item => { const cb = takeCb(item); completeWrite(stream, item, err, false, direct, synchronous); return cb; });
      else if (holdForFinish) { finishHeldCbs = current.batch.map(item => { const cb = takeCb(item); completeWrite(stream, item, err, false, direct, synchronous); return cb; }); finishHeldErr = err; state.deferPending++; }
      else if (finishAfterOuter) {
        const pairs = current.batch.map(item => { const cb = takeCb(item); completeWrite(stream, item, err, false, direct, synchronous); return [cb, err]; });
        (state.finishAfterCbs ??= []).push(...pairs);
        if (pairs.some(([cb]) => cb)) { state.deferPending++; state.finishAfterPending = (state.finishAfterPending || 0) + 1; }
      }
      else for (const item of current.batch) completeWrite(stream, item, err, deferSync, direct, synchronous);
    } else {
      if (deferToAdvance) deferredCbs = [takeCb(current)];
      if (holdForFinish) { finishHeldCbs = [takeCb(current)]; finishHeldErr = err; state.deferPending++; }
      if (finishAfterOuter) {
        const cb = takeCb(current);
        (state.finishAfterCbs ??= []).push([cb, err]);
        if (cb) { state.deferPending++; state.finishAfterPending = (state.finishAfterPending || 0) + 1; }
      }
      completeWrite(stream, current, err, deferToAdvance || holdForFinish || finishAfterOuter ? false : deferSync, direct, synchronous);
    }
    // A synchronous hook can still push output, enqueue work or destroy
    // the stream after cb(). Keep its queue position until it returns.
    if (inline && synchronous) completed = true;
    else {
      // The last write callback retires before finalization starts, so a
      // destroy there still cancels the queued finish. Ordinary queued
      // writes keep starting ahead of the callback.
      const nextEntry = state.pendingIndex < state.pending.length
        ? state.pending[state.pendingIndex] : state.corkBuffer[0];
      if (deferredCbs && nextEntry?.kind === "finish" && !state.cancelDestroyedWrites) {
        state.deferExecuting = (state.deferExecuting || 0) + 1;
        try { for (const cb of deferredCbs) if (cb) cb(err); }
        finally { state.deferExecuting--; }
        deferredCbs = null;
      }
      if (deferredCbs) state.outerDeferredOwed = (state.outerDeferredOwed || 0) + 1;
      try { advance(); }
      finally {
        if (deferredCbs) {
          state.deferExecuting = (state.deferExecuting || 0) + 1;
          try { for (const cb of deferredCbs) if (cb) cb(err); }
          finally { state.deferExecuting--; state.outerDeferredOwed--; }
        }
      }
    }
  };
  const runFinishHeld = () => {
    if (!finishHeldCbs) return;
    const cbs = finishHeldCbs;
    finishHeldCbs = null;
    state.deferPending--;
    state.deferExecuting = (state.deferExecuting || 0) + 1;
    try { for (const cb of cbs) if (cb) cb(finishHeldErr); }
    finally { state.deferExecuting--; }
  };
  // The held callbacks and the finish advance run after write() returns,
  // so a caller closing over the assignment of write()'s result is safe.
  const deferFinishHeld = deferAdvance => {
    queueMicrotask(() => {
      synchronous = true;
      try { runFinishHeld(); advance(deferAdvance); }
      finally { synchronous = false; }
      if (successor && successor.kind !== "finish") {
        const next = successor;
        successor = undefined;
        startWrite(stream, state, next);
      }
    });
  };
  const advance = (defer = false) => {
    state.advanceDepth = (state.advanceDepth || 0) + 1;
    try { advanceInner(defer); } finally { state.advanceDepth--; }
  };
  const advanceInner = (defer = false) => {
    const pressureDeferred = state.active?.pressureDeferred;
    state.active = null;
    if (state.cancelDestroyedWrites) {
      cancelPendingWrites(state);
      return;
    }
    // A queued finish reached from a nested dispatch waits until the
    // outer frame has notified its deferred callbacks; this write's own
    // callbacks (finishAfterCbs) then run after the finish advance.
    const peeked = state.pendingIndex < state.pending.length
      ? state.pending[state.pendingIndex] : state.corkBuffer[0];
    if (inline && peeked?.kind === "finish" && (state.outerDeferredOwed > 0 || state.finishAfterCbs?.length) && !state.finishAdvanceDeferred) {
      state.finishAdvanceDeferred = true;
      queueMicrotask(() => {
        synchronous = true;
        try { advance(); }
        finally { synchronous = false; state.finishAdvanceDeferred = false; }
        const afterCbs = state.finishAfterCbs;
        if (afterCbs?.length) {
          state.finishAfterCbs = null;
          if (state.finishAfterPending) { state.deferPending -= state.finishAfterPending; state.finishAfterPending = 0; }
          state.deferExecuting = (state.deferExecuting || 0) + 1;
          try { for (const [cb, cbErr] of afterCbs) if (cb) cb(cbErr); }
          finally { state.deferExecuting--; }
        }
        if (successor && successor.kind !== "finish") {
          const next = successor;
          successor = undefined;
          startWrite(stream, state, next);
        }
      });
      return;
    }
    const next = takePendingEntry(state);
    if (next) {
      if (defer) startWrite(stream, state, next, null);
      else if (inline && next.kind === "finish") {
        if (!synchronous || frameDeferredDispatch || frameAsyncOrigin) next.asyncOrigin = true;
        state.tickOrigin = next.tickOrigin;
        // Pressure has already deferred the finish off the write stack.
        next.finish(!pressureDeferred);
      } else if (inline && synchronous) {
        if (frameDeferredDispatch || frameAsyncOrigin) next.asyncOrigin = true;
        successor = state.active = next;
      } else {
        if (!synchronous || frameDeferredDispatch || frameAsyncOrigin) next.asyncOrigin = true;
        startWrite(stream, state, next, inline ? state.tickOrigin : null);
      }
    }
  };
  try {
    if (entry.kind === "batch") {
      stream._writev(entry.batch.map(item => ({ chunk: item.chunk, encoding: item.encoding })), done);
    } else stream._write(entry.chunk, entry.encoding, done);
  } catch (err) {
    if (!entry) {
      // A throw after cb() exits the iterative dispatch loop. Release the
      // completed write and leave any successor runnable before rethrowing.
      if (completed) { if (finishHeldCbs) deferFinishHeld(true); else advance(true); }
      throw err;
    }
    done(err);
  }
  if (completed) { if (finishHeldCbs) deferFinishHeld(false); else advance(); }
  synchronous = false;
  // A synchronous write can supply EOF itself, or hand the read on to
  // the next queued write or finalizer. A held callback ends that window.
  if (state.readAfterEnd) {
    if (entry) finishDeferredRead(stream, state);
    else if (state.active?.kind === "finish" && !stream._readableState.ended && !("_final" in stream))
      state.readAfterEnd = false;
  }
  if (state.active === successor) return successor;
}

function finishDeferredRead(stream, state) {
  state.readAfterEnd = false;
  if (stream._readableState.ended) maybeEmitEnd(stream, true);
}

// A generic write failure terminates the whole queue, including a
// pending finish. File streams and transports own their teardown.
function settleSynchronousWriteError(stream, state, error) {
  // Keep the active entry as a dispatch barrier while notifying callbacks.
  // Reentrant writes are admitted to the failed queue (including their
  // lengths) and must settle before the error event, without running hooks.
  const notify = (entry, accounted) => {
    if (entry.kind === "finish") return;
    for (const item of entry.batch || [entry]) {
      if (!accounted) state.length -= item.length;
      const cb = item.cb;
      item.cb = null;
      if (cb) cb(error);
    }
  };
  notify(state.active, true); // The active bytes were subtracted at completion.
  while (state.pendingIndex < state.pending.length || state.corkBuffer.length) {
    if (state.pendingIndex === state.pending.length) {
      state.pending = state.corkBuffer;
      state.pendingIndex = 0;
      state.corkBuffer = [];
    }
    const index = state.pendingIndex++;
    const entry = state.pending[index];
    state.pending[index] = undefined;
    notify(entry, false);
  }
  takePendingWrites(state);
  const ends = state.endCallbacks.splice(0);
  if (state.autoDestroy) {
    if (!state.destroyed) stream.destroy(error);
    for (const cb of ends) cb(error);
  } else {
    if (!state.destroyed) stream.emit("error", error);
    for (const cb of ends) cb(error);
  }
}

function failWriteQueue(stream, error, synchronous, defer = false) {
  const state = stream._writableState;
  state.writeFailed = true;
  state.errored = error;
  if (stream._readableState) stream._readableState.errored = error;
  // Node sees a synchronous write error before end() commits its
  // ended flag. An asynchronous error arrives after that transition.
  if (synchronous) state.ended = false;
  if (defer) {
    state.length -= state.active.length;
    queueMicrotask(() => settleWriteFailure(stream, state, error, synchronous));
  } else settleWriteFailure(stream, state, error, synchronous);
}
function settleWriteFailure(stream, state, error, synchronous) {
  // Detach both queues before callbacks can destroy the stream with
  // a different reason. The write error still owns all these callbacks.
  const ends = state.endCallbacks.splice(0);
  settlePendingWrites(state, cb => cb(error));
  if (!synchronous) for (const cb of ends) cb(error);
  if (!state.destroyed) {
    if (state.autoDestroy) stream.destroy(error);
    else stream.emit("error", error);
  }
  if (synchronous) for (const cb of ends) cb(error);
}

function completeWrite(stream, entry, error, deferCallback = false, direct = false, synchronousCompletion = false) {
  const state = stream._writableState;
  state.length -= entry.length;
  if (state.ended && state.length === 0 && (!state.closed || synchronousCompletion)) state.endDrained = true;
  const cb = entry.cb;
  entry.cb = null;
  // The write has its result even while its callback is running and
  // advance() has not retired the active entry yet.
  entry.completed = true;
  // A synchronous transform releases the queue immediately, but the
  // caller cannot observe its write callback until write() returns.
  if (deferCallback) {
    // A canceled write's failure is still its result even when the
    // callback itself is deferred past the cancellation advance.
    if (error && state.cancelDestroyedWrites && !state.errored) {
      state.errored = error;
      if (stream._readableState) stream._readableState.errored = error;
    }
    // Transport streams do not own close: a deferred failure still has
    // to reach destroy(error) so the error propagates instead of being
    // absorbed by the queued callback alone.
    if (error && !ownsWritableClose(state)) {
      if (!state.errored) {
        state.errored = error;
        if (stream._readableState) stream._readableState.errored = error;
      }
      if (!state.destroyed && !state.cancelFileWrites) stream.destroy(error);
    }
    if (cb) {
      const canceledEnds = state.afterWrite = [];
      // A completed inline write whose user callback is still queued is
      // not retired yet; late observers must keep it visible.
      state.deferPending++;
      queueMicrotask(() => {
        state.deferPending--;
        if (state.afterWrite === canceledEnds) state.afterWrite = null;
        state.deferExecuting = (state.deferExecuting || 0) + 1;
        try { cb(error); }
        finally {
          // The cancellation was accepted before cleanup settled. A later
          // destroy error must not discard it or change the reason.
          for (const end of canceledEnds) end(destroyedOperationError("end"));
          state.deferExecuting--;
        }
      });
    }
  } else if (state.cancelFileWrites) {
    if (error && !state.destroyed) stream.destroy(error);
    if (cb) cb(error);
    if (state.destroyed) return;
  } else if (state.cancelDestroyedWrites) {
    // A late failure is still the active write's result. Keep the first stream
    // error for buffered callbacks without emitting another 'error' after close.
    if (error && !state.errored) {
      state.errored = error;
      if (stream._readableState) stream._readableState.errored = error;
    }
    if (cb) cb(error);
    return;
  } else {
    if (error) stream.emit("error", error);
    if (cb) cb(error);
  }
  maybeDrain(state, direct);
}
function maybeDrain(state, direct = false) {
  if (state.needDrain && (state.length < state.highWaterMark || (direct && state.length === 0))) {
    state.needDrain = false;
    queueMicrotask(state.drain);
  }
}

// Duplex: readable + writable. Compose by inheriting Readable and copying Writable's methods.
function Duplex(opts) {
  if (!(this instanceof Duplex)) return new Duplex(opts);
  if (opts === undefined) opts = {};
  Readable.call(this, opts);
  this._writableState = writableState(this, opts);
  duplexKinds.set(this._writableState, Duplex);
  if (opts.readable === false) {
    this.readable = false;
    this._readableState.disabled = true;
    this._readableState.ended = this._readableState.endEmitted = true;
    deliveredReadableEnds.add(this._readableState);
  }
  if (opts.writable === false) {
    this._writableState.disabled = true;
    this._writableState.ended = this._writableState.finished = true;
  }
  this.writable = opts.writable !== false;
  if (typeof opts.write === "function") this._write = opts.write;
  if (typeof opts.writev === "function") this._writev = opts.writev;
  if (typeof opts.final === "function") this._final = opts.final;
  if (typeof opts.destroy === "function") this._destroy = opts.destroy;
}
defineMethods(Duplex, class extends Readable {
  destroy(err) { return destroyWritable(this, err); }

  _resetForReconnect() {
    const {encoding, highWaterMark} = this._readableState;
    this._readableState = new Readable({encoding, highWaterMark})._readableState;
    if (this.listenerCount("data")) this._readableState.flowing = true;
    const previous = this._writableState;
    const kind = duplexKinds.get(previous);
    this._writableState = writableState(this, {highWaterMark: previous.highWaterMark});
    this._writableState.deferWriteDispatch = previous.deferWriteDispatch;
    if (kind) duplexKinds.set(this._writableState, kind);
    this.readable = this.writable = true;
  }
});
for (const m of ["_write", "_destroy", "write", "_queueBatch", "end", "cork", "uncork", "setDefaultEncoding"]) {
  Duplex.prototype[m] = Writable.prototype[m];
}
for (const name of ["writable", "writableLength", "writableHighWaterMark", "writableObjectMode", "writableCorked", "writableEnded", "writableFinished", "destroyed", "closed", "errored"]) {
  Object.defineProperty(Duplex.prototype, name, Object.getOwnPropertyDescriptor(Writable.prototype, name));
}

function Transform(opts) {
  if (!(this instanceof Transform)) return new Transform(opts);
  if (opts === undefined) opts = {};
  Duplex.call(this, opts);
  duplexKinds.set(this._writableState, Transform);
  if (typeof opts.transform === "function") this._transform = opts.transform;
  if (typeof opts.flush === "function") this._flush = opts.flush;
}
defineMethods(Transform, class extends Duplex {
  _transform(chunk, encoding, cb) { cb(null, chunk); }
  _write(chunk, encoding, cb) {
    this._transform(chunk, encoding, (err, data) => {
      if (err) return cb(err);
      if (data != null) this.push(data);
      // Keep a full output buffer charged until write() reports pressure.
      const state = this._readableState;
      const active = this._writableState.active;
      if (state.inDuplexHook && active && state.length && state.length >= state.highWaterMark) {
        active.pressureDeferred = true;
        queueMicrotask(cb);
      } else cb();
    });
  }
  _final(cb) {
    if (!this._flush) {
      this.push(null);
      cb();
      return;
    }
    this._flush((err, data) => {
      if (!this._readableState.destroyed) {
        if (data != null) this.push(data);
        this.push(null);
      }
      cb(err);
    });
  }
});

function PassThrough(opts) {
  if (!(this instanceof PassThrough)) return new PassThrough(opts);
  Transform.call(this, opts);
}
defineMethods(PassThrough, class extends Transform {
  _transform(chunk, encoding, cb) { cb(null, chunk); }
});

// Readable.from(iterable) — async or sync.
Readable.from = function (iterable, opts) {
  const r = new Readable(opts);
  (async () => {
    try {
      for await (const chunk of iterable) r.push(chunk);
      r.push(null);
    } catch (err) { r.destroy(err); }
  })();
  return r;
};

function prematureClose() {
  const e = new Error("Premature close");
  e.code = "ERR_STREAM_PREMATURE_CLOSE";
  return e;
}

// eos/finished: invoke cb exactly once when the stream is fully done. For a duplex/transform we
// wait for BOTH the readable side ('end') and the writable side ('finish'); a bare 'close' (from
// destroy() without an error) before completion is a premature close, matching Node.
function finished(stream, opts, cb) {
  if (typeof opts === "function") { cb = opts; opts = {}; }
  opts = opts || {};
  const rState = stream._readableState;
  const wState = stream._writableState;
  const wantReadable = opts.readable !== false && !!rState;
  const wantWritable = opts.writable !== false && !!wState;
  const generic = !!wState && ownsWritableClose(wState);
  const readableDrained = () => generic && rState?.ended && rState.length === 0;
  // A late readable-only observer can see EOF without consuming it.
  // Whole-stream observers still wait for delivery of end or close.
  let readableDone = !wantReadable || rState.endEmitted || (!wantWritable && readableDrained());
  let writableDone = !wantWritable || wState.finished;
  let called = false;

  let recheckClosed = null;
  const cleanup = (keepError = false) => {
    if (recheckClosed) wState?.finishedRechecks?.delete(recheckClosed);
    if (!stream.removeListener) return;
    stream.removeListener("end", onend);
    stream.removeListener("finish", onfinish);
    stream.removeListener("close", onclose);
    if (!keepError) stream.removeListener("error", onerror);
  };
  // A writable-only Duplex still waits for cleanup. Watching just one side
  // of a two-sided stream instead completes at that side's event. Coverage
  // is whole-stream when every enabled side is wanted; a disabled side
  // (Duplex({writable:false})) needs no separate want.
  const readableEnabled = !!rState && !rState.disabled;
  const writableEnabled = !!wState && !wState.disabled;
  const wholeStream = (!readableEnabled || wantReadable) && (!writableEnabled || wantWritable);
  const waitForClose = generic && wholeStream && wState.autoDestroy && wState.emitClose;
  const settle = (err, fromEvent = false) => {
    if (called) return;
    called = true;
    // A failed write can be followed by another error during destruction.
    // Keep observing generic streams until the caller explicitly detaches.
    cleanup(generic);
    if (generic && fromEvent) cb(err);
    else queueMicrotask(() => cb(err || null));
  };
  const check = (fromEvent = false) => {
    if (!readableDone || !writableDone) return;
    // If an earlier end/finish listener already started destruction, Node
    // settles at that event even when the destroy hook is still pending.
    if (waitForClose && !wState.closed && !(fromEvent && wState.destroyed)) return;
    settle(undefined, fromEvent);
  };
  const onend = () => { readableDone = true; check(true); };
  const onfinish = () => { writableDone = true; check(true); };
  const onerror = (err) => settle(err || prematureClose(), true);
  const recordedError = () => rState?.errored || wState?.errored;
  // A destroy hook may call cb() without forwarding its input error.
  const closeError = () => {
    // An idle Duplex can reach EOF without delivering end. Unread data
    // still makes closure premature, even if the writer has finished.
    const complete = (readableDone || readableDrained()) && (writableDone || (generic && wState.endDrained));
    return recordedError() || (complete ? undefined : prematureClose());
  };
  const onclose = () => settle(closeError(), true);
  // With no close/error event to observe (emitClose:false cleanups), a
  // canceled queued finish can otherwise leave this observer pending
  // after closed=true; recheck it when cleanup completes.
  if (generic) {
    recheckClosed = () => {
      if (!wState.closed || !wState.finishCanceledQueued || wState.finalPending ||
          wState.finishScheduled || wState.deferPending) return;
      if (wState.active?.dispatched && !wState.active.completed) return;
      if (wState.corkBuffer.length) return;
      for (let i = wState.pendingIndex; i < wState.pending.length; i++)
        if (wState.pending[i].kind !== "finish") return;
      settle(closeError());
    };
    (wState.finishedRechecks ??= new Set()).add(recheckClosed);
  }

  stream.on("end", onend);
  stream.on("finish", onfinish);
  stream.on("close", onclose);
  if (opts.error !== false) stream.on("error", onerror);
  // Already errored/destroyed before we attached — fire on the next tick.
  const error = recordedError();
  if (generic && wState.destroyed) {
    // A completed destroy may never emit close, or may have emitted it
    // before registration. Apply the same result as an observed close.
    if (wState.closed) settle(closeError());
    else if (!waitForClose) {
      // A late single-side observer can settle once that side is inactive.
      // A completed active entry (its callback is running) is not
      // outstanding, but writes still queued behind it are.
      const active = wState.active;
      let pendingCount = wState.pending.length - wState.pendingIndex;
      if (finishCanceled(wState)) {
        for (let i = wState.pendingIndex; i < wState.pending.length; i++)
          if (wState.pending[i].kind === "finish") pendingCount--;
      }
      const pending = (active?.dispatched && !active.completed) ||
        pendingCount > 0 || wState.corkBuffer.length ||
        wState.finishScheduled || wState.finalPending || wState.cancelPending || wState.deferPending ||
        (wState.outerDeferredOwed > 0 && wState.advanceDepth > 0);
      if ((!wantWritable && rState) || (!wantReadable && !pending)) settle(error);
    }
  } else if (error) {
    settle(error);
  } else {
    check();
  }
  return () => cleanup();
}

function isNodeStream(x) {
  return !!(x && typeof x === "object" && (x._readableState || x._writableState) && typeof x.on === "function");
}

// pipeline(src, ...transforms, dst[, cb]) with real error propagation and cleanup. Non-stream
// sources/transforms (async iterables, arrays, async generator functions) are adapted through
// Readable.from, so `pipeline(asyncIterable, transform, writable, cb)` works like Node's.
function pipeline(...args) {
  const cb = typeof args[args.length - 1] === "function" ? args.pop() : () => {};
  return runPipeline(args, cb, false);
}

function assertPipeable(part) {
  // Compatibility destinations own their destroyed-state completion path.
  if (http2CompatibilityDestinations.has(part)) return;
  const w = part?._writableState, r = part?._readableState;
  if (w?.destroyed || w?.closed || r?.destroyed || r?.closed) {
    const err = new Error("Cannot pipe to a closed or destroyed stream");
    err.code = "ERR_STREAM_UNABLE_TO_PIPE";
    throw err;
  }
}

function runPipeline(args, cb, drainOutput) {
  const parts = args.flat();
  if (parts.length < 2) throw new Error("pipeline requires at least 2 streams");

  // Validate every receiving stage before pipe() installs listeners or starts
  // flowing. An empty source still needs a destination with end().
  let prefinishedStage = -1;
  for (let i = 1; i < parts.length; i++) {
    const part = parts[i];
    if (typeof part === "function") continue;
    if (typeof part?.write !== "function" || typeof part.end !== "function") {
      const err = new TypeError("The pipeline destination must be a writable stream");
      err.code = "ERR_INVALID_ARG_TYPE";
      throw err;
    }
    assertPipeable(part);
    if (prefinishedStage < 0 && (part._writableState?.finished || part._writableState?.ended) &&
        !http2CompatibilityDestinations.has(part)) prefinishedStage = i;
  }

  const nodes = [];
  let latestGeneratorOutput = 0;
  let done = false;
  let cleanupDestination = () => {};
  let completedDestination;
  let observeCompatibilityCompletion;
  const finish = (err) => {
    if (done) return;
    done = true;
    cleanupDestination();
    if (err) for (const n of nodes) if (isNodeStream(n) && !isDestroyed(n) && n !== completedDestination) n.destroy(err);
    queueMicrotask(() => cb(err || null));
  };

  let current = parts[0];
  if (!isNodeStream(current)) current = Readable.from(current);
  nodes.push(current);

  for (let i = 1; i < parts.length; i++) {
    const part = parts[i];
    const isLast = i === parts.length - 1;
    if (typeof part === "function") {
      // async generator transform / async destination consuming the previous stream.
      let result;
      try { result = part(current); } catch (e) { finish(e); return current; }
      if (isLast && !(result && typeof result[Symbol.asyncIterator] === "function")) {
        Promise.resolve(result).then(() => finish(null), (e) => finish(e));
        current = null;
        break;
      }
      current = Readable.from(result);
      latestGeneratorOutput = nodes.length;
      // Promise callers cannot consume the returned readable, so drain it for finished().
      if (isLast && drainOutput) current.resume();
      nodes.push(current);
    } else {
      const destination = isLast && http2CompatibilityDestinations.get(part);
      if (destination) {
        // The compatibility adapter emits finish even when a reset interrupts
        // the response. Standalone finished(response) observes that event, but
        // pipeline must also verify that every upstream readable completed.
        // A generator may intentionally return early, closing its input
        // without emitting end. Require actual EOF on the adapted output and
        // downstream transforms, not the generator's consumed input.
        const sources = nodes.slice(latestGeneratorOutput).filter(node => node._readableState);
        const ended = new Set(sources.filter(node => deliveredReadableEnds.has(node._readableState)));
        const listeners = sources.map(node => {
          const listener = () => ended.add(node);
          node.prependListener("end", listener);
          return [node, listener];
        });
        let resetBeforeEnd = destination.reset;
        let settingUp = true;
        const allEnded = () => sources.every(node => ended.has(node));
        const onReset = () => { if (settingUp || !allEnded()) resetBeforeEnd = true; };
        destination.resetObservers.add(onReset);
        cleanupDestination = () => {
          destination.resetObservers.delete(onReset);
          for (const [node, listener] of listeners) node.removeListener("end", listener);
        };
        observeCompatibilityCompletion = () => {
          settingUp = false;
          finished(part, err => {
            if (!err && part._writableState.finished) completedDestination = part;
            // finished() may report a previously recorded destination error
            // before its synthetic finish; reset-first pipeline semantics
            // still report premature close. Upstream error listeners invoke
            // finish directly and preserve their original reason.
            finish(resetBeforeEnd ? prematureClose() : err || (!allEnded() ? prematureClose() : null));
          });
        };
      }
      assertPipeable(part);
      current.pipe(part);
      nodes.push(part);
      current = part;
    }
  }

  const nodeErrorListeners = new Map();
  const releasedNodes = new Set();
  for (const n of nodes) if (isNodeStream(n)) {
    const listener = (e) => { if (!releasedNodes.has(n)) finish(e); };
    nodeErrorListeners.set(n, listener);
    n.on("error", listener);
  }
  const releaseNode = (node) => {
    const listener = nodeErrorListeners.get(node);
    const closed = node._writableState?.closed || node._readableState?.closed;
    if (listener && !closed) {
      // Degrade the pipeline listener to a teardown observer: absorb a
      // cleanup error from the intentional destroy (until close) without
      // flipping the successful result or leaving the emission unhandled.
      releasedNodes.add(node);
      node.once("close", () => {
        node.removeListener("error", listener);
        releasedNodes.delete(node);
      });
    }
    // The canceled input is destroyed before completion is reported;
    // its cleanup must not flip an otherwise successful pipeline.
    if (!isDestroyed(node)) node.destroy();
  };
  if (current) {
    if (observeCompatibilityCompletion) observeCompatibilityCompletion();
    // A terminal Duplex can retain unread output for its caller. Generator
    // outputs have no writable side, so keep watching their readable end.
    else if (current._writableState) {
      // EOF can reach the destination while a piped writer still owns
      // its final callback. A generator may have stopped its input early.
      let remaining = 0;
      const observers = [];
      // Inputs a generator may stop consuming early are destroyed without
      // EOF by design; their whole-stream observers must not turn that
      // intentional cancellation into a premature-close failure, nor keep
      // the pipeline waiting when the generator never touches them.
      const cancellable = [];
      const releaseCancellable = () => {
        for (const entry of cancellable) {
          if (entry.settled) continue;
          const rState = entry.node._readableState;
          // Buffered EOF that was never delivered still releases: an idle
          // input will not emit end/close without a read.
          if (deliveredReadableEnds.has(rState)) continue;
          entry.settled = true;
          entry.cleanup();
          releaseNode(entry.node);
          remaining--;
        }
      };
      const retained = new Set();
      const observe = (node, opts, isCancellable = false) => {
        remaining++;
        const entry = { node, settled: false, cleanup: () => {} };
        if (isCancellable) cancellable.push(entry);
        entry.cleanup = finished(node, opts, err => {
          if (entry.settled) return;
          entry.settled = true;
          if (err) {
            if (!(isCancellable && err.code === "ERR_STREAM_PREMATURE_CLOSE")) return finish(err);
          } else if (node === current) {
            completedDestination = current;
            releaseCancellable();
          }
          // Leave queued teardown errors from finish listeners in control.
          if (--remaining === 0)
            queueMicrotask(() => process.nextTick(() => finish(current._writableState.errored)));
        });
        observers.push(entry.cleanup);
      };
      // Observe the two sides independently. An intermediate can still
      // be cleaning up after both of its pipe endpoints have completed.
      // A writable-disabled source is outside that slice, but its
      // readable side is the whole stream: observe it whole-stream so
      // an asynchronous _destroy error still settles the pipeline.
      for (const [index, node] of nodes.entries()) {
        if (node === current) continue;
        if (node._writableState?.disabled && node._readableState && !node._readableState.disabled) {
          observe(node, {}, index < latestGeneratorOutput);
          retained.add(node);
          continue;
        }
        if (index <= latestGeneratorOutput) {
          // A receiving stage that was already finished settles its
          // writable-only observer immediately; retain the predecessor's
          // completion so a later write-after-end error still lands.
          if (index === prefinishedStage - 1 && node._readableState && !node._readableState.disabled) {
            observe(node, { writable: false });
            retained.add(node);
          }
          continue;
        }
        if (node._readableState && !node._readableState.disabled) {
          observe(node, { writable: false });
          retained.add(node);
        }
        if (node._writableState) observe(node, { readable: false });
      }
      observe(current, { readable: false });
      // A receiving stage ended from outside after setup must not let
      // the pipeline succeed ahead of its predecessor: retain the
      // predecessor's completion when the stage finishes, before its
      // own observer decrements.
      const stageFinishListeners = [];
      for (const [index, node] of nodes.entries()) {
        if (index === 0 || !node._writableState || http2CompatibilityDestinations.has(node)) continue;
        const predIndex = index - 1;
        const onStageFinish = () => {
          if (done || predIndex < latestGeneratorOutput) return;
          const pred = nodes[predIndex];
          if (!pred || retained.has(pred)) return;
          if (!pred._readableState || pred._readableState.disabled) return;
          retained.add(pred);
          observe(pred, { writable: false });
        };
        if (typeof node.prependListener === "function") node.prependListener("finish", onStageFinish);
        else node.on("finish", onStageFinish);
        stageFinishListeners.push([node, onStageFinish]);
      }
      cleanupDestination = () => {
        for (const cleanup of observers) cleanup();
        for (const [node, listener] of stageFinishListeners) node.removeListener("finish", listener);
      };
    } else {
      // Terminal generator output has no writable side, but a
      // writable-disabled source still gets the whole-stream observer.
      // Inputs before a generator get the same intentional-cancellation
      // treatment as the writable-terminal branch.
      const observers = [];
      let remaining = 0;
      const cancellable = [];
      const releaseCancellable = () => {
        for (const entry of cancellable) {
          if (entry.settled) continue;
          const rState = entry.node._readableState;
          if (deliveredReadableEnds.has(rState)) continue;
          entry.settled = true;
          entry.cleanup();
          releaseNode(entry.node);
          remaining--;
        }
      };
      const settle = err => {
        if (err) return finish(err);
        if (--remaining === 0) finish(null);
      };
      for (const [index, node] of nodes.entries()) {
        if (node === current) continue;
        if (node._writableState?.disabled && node._readableState && !node._readableState.disabled) {
          remaining++;
          const entry = { node, settled: false, cleanup: () => {} };
          const isCancellable = index < latestGeneratorOutput;
          if (isCancellable) cancellable.push(entry);
          entry.cleanup = finished(node, {}, err => {
            if (entry.settled) return;
            entry.settled = true;
            if (err && isCancellable && err.code === "ERR_STREAM_PREMATURE_CLOSE") err = null;
            settle(err);
          });
          observers.push(entry.cleanup);
        }
      }
      remaining++;
      finished(current, err => {
        if (!err) releaseCancellable();
        settle(err);
      });
      cleanupDestination = () => { for (const cleanup of observers) cleanup(); };
    }
  }
  return current || nodes[nodes.length - 1];
}

const streamPromises = {
  finished(stream, opts) {
    return new Promise((resolve, reject) => {
      const cleanup = finished(stream, opts || {}, err => {
        if (opts?.cleanup) cleanup();
        if (err) reject(err);
        else resolve();
      });
    });
  },
  pipeline(...args) {
    return new Promise((resolve, reject) => runPipeline(args, (err) => (err ? reject(err) : resolve()), true));
  },
};

// --- state helpers, matching Node's public predicates ---
function destroy(stream, err) { if (stream && typeof stream.destroy === "function") stream.destroy(err); return stream; }
function isDestroyed(stream) {
  const r = stream && stream._readableState, w = stream && stream._writableState;
  return !!((r && r.destroyed) || (w && w.destroyed));
}
// Kept from startup: scripts can delete or replace the global.
const WebReadableStream = globalThis.ReadableStream;
function isWebReadable(stream) { return stream instanceof WebReadableStream; }
function isErrored(stream) {
  if (isWebReadable(stream)) return stream._state === "errored";
  const r = stream && stream._readableState, w = stream && stream._writableState;
  return !!((r && r.errored) || (w && w.errored) || (stream && stream.errored));
}
function isReadable(stream) {
  // A Web stream closed by its source stays readable until the queued chunks are read.
  if (isWebReadable(stream)) {
    return stream._state === "readable" || (stream._state === "closed" && stream._chunks.length > 0);
  }
  const r = stream && stream._readableState;
  if (!r) return !!(stream && stream.readable === true);
  return !r.ended && !r.endEmitted && !r.destroyed && stream.readable !== false;
}
function isWritable(stream) {
  const w = stream && stream._writableState;
  if (!w) return !!(stream && stream.writable === true);
  return !w.ended && !w.finished && !w.destroyed && stream.writable !== false;
}
function isDisturbed(stream) {
  if (isWebReadable(stream)) return stream._disturbed;
  const r = stream && stream._readableState;
  return !!(r && (r.dataEmitted || (r.destroyed && !r.endEmitted)));
}

let defaultHighWaterMark = 65536;
let defaultHighWaterMarkObjectMode = 16;
function getDefaultHighWaterMark(objectMode) { return objectMode ? defaultHighWaterMarkObjectMode : defaultHighWaterMark; }
function setDefaultHighWaterMark(objectMode, value) {
  if (objectMode) defaultHighWaterMarkObjectMode = value; else defaultHighWaterMark = value;
}

function _isArrayBufferView(x) { return ArrayBuffer.isView(x); }
function _isUint8Array(x) { return x instanceof Uint8Array; }
function _uint8ArrayToBuffer(chunk) { return Buffer.from(chunk.buffer, chunk.byteOffset, chunk.byteLength); }

// addAbortSignal(signal, stream): destroy `stream` with an ABORT_ERR when `signal` aborts.
function addAbortSignal(signal, stream) {
  if (!signal || typeof signal.addEventListener !== "function") return stream;
  const abort = () => {
    const onAbort = transportAbortHandlers.get(stream);
    if (onAbort) return onAbort(signal.reason);
    let err = signal.reason;
    if (!err) { err = new Error("The operation was aborted"); err.code = "ABORT_ERR"; err.name = "AbortError"; }
    if (typeof stream.destroy === "function") stream.destroy(err);
  };
  if (signal.aborted) queueMicrotask(abort);
  else signal.addEventListener("abort", abort, { once: true });
  return stream;
}

// duplexPair(): two crossed Duplexes — writes to one surface as readable data on the other.
function duplexPair() {
  let a, b;
  a = new Duplex({ read() {}, write(chunk, enc, cb) { b.push(chunk); cb(); }, final(cb) { b.push(null); cb(); } });
  b = new Duplex({ read() {}, write(chunk, enc, cb) { a.push(chunk); cb(); }, final(cb) { a.push(null); cb(); } });
  return [a, b];
}

// compose(...streams): fuse a chain into a single Duplex (write → head, read ← tail).
function compose(...streams) {
  streams = streams.flat().filter((s) => s != null);
  if (streams.length === 0) return new PassThrough();
  const head = streams[0];
  const tail = streams[streams.length - 1];
  for (let i = 0; i < streams.length - 1; i++) streams[i].pipe(streams[i + 1]);
  const d = new Duplex({
    read() {},
    write(chunk, enc, cb) { head.write(chunk, enc); cb(); },
    final(cb) { head.end(); cb(); },
  });
  if (tail.on) {
    tail.on("data", (c) => d.push(c));
    tail.on("end", () => d.push(null));
  }
  for (const s of streams) if (s.on) s.on("error", (e) => d.destroy(e));
  return d;
}

Stream.Readable = Readable;
Stream.Writable = Writable;
Stream.Duplex = Duplex;
Stream.Transform = Transform;
Stream.PassThrough = PassThrough;
Stream.Stream = Stream;
Stream.finished = finished;
Stream.pipeline = pipeline;
Stream.promises = streamPromises;
Stream.destroy = destroy;
Stream.addAbortSignal = addAbortSignal;
Stream.compose = compose;
Stream.duplexPair = duplexPair;
Stream.isDestroyed = isDestroyed;
Stream.isErrored = isErrored;
Stream.isReadable = isReadable;
Stream.isWritable = isWritable;
Stream.isDisturbed = isDisturbed;
Stream.getDefaultHighWaterMark = getDefaultHighWaterMark;
Stream.setDefaultHighWaterMark = setDefaultHighWaterMark;
Stream._isArrayBufferView = _isArrayBufferView;
Stream._isUint8Array = _isUint8Array;
Stream._uint8ArrayToBuffer = _uint8ArrayToBuffer;

__builtins.set("stream", Stream);

// node:stream/web — the WHATWG streams. lumen-web already ships these as globals (spec-correct
// pull/backpressure, BYOB, and CompressionStream/DecompressionStream over the shared DEFLATE
// codec), so re-export the exact same constructors by identity.
const webStreams = {};
for (const name of [
  "ReadableStream", "ReadableStreamDefaultReader", "ReadableStreamBYOBReader",
  "ReadableStreamDefaultController", "ReadableByteStreamController", "ReadableStreamBYOBRequest",
  "WritableStream", "WritableStreamDefaultWriter", "WritableStreamDefaultController",
  "TransformStream", "TransformStreamDefaultController",
  "ByteLengthQueuingStrategy", "CountQueuingStrategy",
  "TextEncoderStream", "TextDecoderStream", "CompressionStream", "DecompressionStream",
]) {
  if (typeof globalThis[name] !== "undefined") webStreams[name] = globalThis[name];
}
__builtins.set("stream/web", webStreams);
