// A minimal but functional `ReadableStream` — default readers only (no BYOB/byte streams, no
// `tee()`, no piping, no `WritableStream`/`TransformStream`). Chunks are queued and served from the
// queue, pulling from the underlying source on demand. lumen buffers request/response bodies, so a
// stream backed by a *synchronous* source can also be drained synchronously (see `_readSync`, used
// by the Request/Response body interop in fetch.js).

const kSyncRead = Symbol("syncRead");
const kStream = Symbol("stream");
const kWatchClosed = Symbol("watchClosed");

class ReadableStreamDefaultController {
  constructor(stream) {
    this[kStream] = stream;
  }
  enqueue(chunk) {
    const s = this[kStream];
    if (s._state !== "readable") throw new TypeError("stream is not in a readable state");
    s._chunks.push(chunk);
    s._fulfillReads();
  }
  close() {
    const s = this[kStream];
    if (s._state !== "readable") return;
    s._state = "closed";
    s._fulfillReads();
  }
  error(e) {
    const s = this[kStream];
    if (s._state !== "readable") return;
    s._state = "errored";
    s._storedError = e;
    s._chunks = [];
    s._fulfillReads();
  }
  get desiredSize() {
    const s = this[kStream];
    if (s._state === "errored") return null;
    if (s._state === "closed") return 0;
    return 1; // backpressure is not enforced (bodies are already buffered)
  }
}

// A byte-stream controller (`type: 'bytes'`). Chunks are stored as Uint8Arrays; a default reader
// yields them whole, a BYOB reader copies into caller-provided views. `autoAllocateChunkSize`
// enables the byobRequest zero-copy pull path.
class ReadableByteStreamController {
  constructor(stream) {
    this[kStream] = stream;
    this._byobRequest = null;
  }
  enqueue(chunk) {
    const s = this[kStream];
    if (s._state !== "readable") throw new TypeError("stream is not in a readable state");
    if (!ArrayBuffer.isView(chunk)) throw new TypeError("byte stream enqueue expects an ArrayBufferView");
    s._chunks.push(new Uint8Array(chunk.buffer, chunk.byteOffset, chunk.byteLength).slice());
    // The read this request was for gets the chunk, so the source must lose access to its view.
    if (this._byobRequest) this._byobRequest.view = null;
    this._byobRequest = null;
    s._fulfillReads();
  }
  close() {
    const s = this[kStream];
    if (s._state !== "readable") return;
    s._state = "closed";
    s._fulfillReads();
  }
  error(e) {
    const s = this[kStream];
    if (s._state !== "readable") return;
    s._state = "errored";
    s._storedError = e;
    s._chunks = [];
    s._fulfillReads();
  }
  get byobRequest() {
    return this._byobRequest;
  }
  get desiredSize() {
    const s = this[kStream];
    if (s._state === "errored") return null;
    if (s._state === "closed") return 0;
    return 1;
  }
}

// The view handed to a byte source during an auto-allocated BYOB pull; the source writes into it
// and calls respond(n) (or respondWithNewView).
class ReadableStreamBYOBRequest {
  constructor(controller, view) {
    this[kStream] = controller[kStream];
    this._controller = controller;
    this.view = view;
  }
  respond(bytesWritten) {
    const s = this[kStream];
    const filled = new Uint8Array(this.view.buffer, this.view.byteOffset, bytesWritten);
    s._chunks.push(filled.slice());
    this._controller._byobRequest = null;
    this.view = null;
    s._fulfillReads();
  }
  respondWithNewView(view) {
    const s = this[kStream];
    s._chunks.push(new Uint8Array(view.buffer, view.byteOffset, view.byteLength).slice());
    this._controller._byobRequest = null;
    this.view = null;
    s._fulfillReads();
  }
}

// Transfer ownership before resolving a BYOB read. Clearing request.view alone
// cannot revoke views that the underlying source saved during pull().
function transferByobView(view, byteLength) {
  const offset = view.byteOffset;
  const length = byteLength / (view.BYTES_PER_ELEMENT || 1);
  const buffer = transferBuffer.call(view.buffer);
  return new view.constructor(buffer, offset, length);
}

// Copy queued bytes into the target, splitting a partial chunk back onto the queue.
function fillFromQueue(stream, view) {
  const target = new Uint8Array(view.buffer, view.byteOffset, view.byteLength);
  let filled = 0;
  while (filled < target.length && stream._chunks.length) {
    const head = stream._chunks[0];
    const take = Math.min(head.length, target.length - filled);
    target.set(head.subarray(0, take), filled);
    filled += take;
    if (take === head.length) stream._chunks.shift();
    else stream._chunks[0] = head.subarray(take);
  }
  return transferByobView(view, filled);
}

class ReadableStreamBYOBReader {
  constructor(stream) {
    if (!(stream instanceof ReadableStream) || !stream._isBytes) {
      throw new TypeError("BYOB reader requires a byte ReadableStream");
    }
    if (stream.locked) throw new TypeError("stream is already locked to a reader");
    this[kStream] = stream;
    stream._reader = this;
    this._byob = true;
    this._readRequests = [];
    this._closedResolve = null;
    this._closedReject = null;
    this._closedPromise = null;
  }
  read(view) {
    const s = this[kStream];
    if (!s) return Promise.reject(new TypeError("reader has been released"));
    if (!ArrayBuffer.isView(view)) return Promise.reject(new TypeError("BYOB read expects an ArrayBufferView"));
    // A detached buffer also has length 0; ask it first, a DataView over one throws.
    if (view.buffer.byteLength === 0 || view.byteLength === 0) {
      return Promise.reject(new TypeError("BYOB read expects a view that is not empty"));
    }
    s._disturbed = true;
    if (s._chunks.length) return Promise.resolve({ value: fillFromQueue(s, view), done: false });
    if (s._state === "errored") return Promise.reject(s._storedError);
    if (s._state === "closed") {
      return Promise.resolve({ value: transferByobView(view, 0), done: true });
    }
    // Take ownership immediately so the caller cannot reuse or detach a
    // pending request's buffer before the source responds.
    try {
      view = transferByobView(view, view.byteLength);
    } catch (error) {
      return Promise.reject(error);
    }
    const result = new Promise((resolve, reject) => this._readRequests.push({ view, resolve, reject }));
    s._maybePull();
    return result;
  }
  releaseLock() {
    const s = this[kStream];
    if (!s) return;
    if (this._readRequests.length) throw new TypeError("cannot release a reader with pending reads");
    s._reader = null;
    this[kStream] = null;
  }
  cancel(reason) {
    const s = this[kStream];
    if (!s) return Promise.reject(new TypeError("reader has been released"));
    s._reader = null;
    this[kStream] = null;
    return s.cancel(reason);
  }
  get closed() {
    if (!this._closedPromise) {
      this._closedPromise = new Promise((res, rej) => {
        this._closedResolve = res;
        this._closedReject = rej;
      });
      const s = this[kStream];
      if (!s || s._state === "closed") this._closedResolve(undefined);
      else if (s._state === "errored") this._closedReject(s._storedError);
    }
    return this._closedPromise;
  }
}

class ReadableStreamDefaultReader {
  constructor(stream) {
    if (!(stream instanceof ReadableStream)) throw new TypeError("not a ReadableStream");
    if (stream.locked) throw new TypeError("stream is already locked to a reader");
    this[kStream] = stream;
    stream._reader = this;
    this._readRequests = []; // pending { resolve, reject }
    this._closedPromise = null; // created lazily so an un-awaited error isn't an unhandled rejection
    this._closedResolve = null;
    this._closedReject = null;
  }
  read() {
    const s = this[kStream];
    if (!s) return Promise.reject(new TypeError("reader has been released"));
    s._disturbed = true;
    if (s._chunks.length) return Promise.resolve({ value: s._chunks.shift(), done: false });
    if (s._state === "errored") return Promise.reject(s._storedError);
    if (s._state === "closed") return Promise.resolve({ value: undefined, done: true });
    // A native, synchronous source always settles exactly one read. No
    // pending request, controller queue or pull continuation is needed.
    const read = s[kSyncRead];
    if (read) {
      let value;
      try { value = read(); }
      catch (err) {
        s._controller.error(err);
        return Promise.reject(err);
      }
      if (value !== null) return Promise.resolve({ value, done: false });
      s._controller.close();
      return Promise.resolve({ value: undefined, done: true });
    }
    // Queue the request first: a chunk that `pull` enqueues belongs to it even if `pull` then fails.
    const result = new Promise((resolve, reject) => this._readRequests.push({ resolve, reject }));
    s._maybePull();
    return result;
  }
  // Non-standard internal: get one chunk without awaiting, for synchronous body draining. Returns
  // `{ pending: true }` when the source can't produce synchronously.
  _readSync() {
    const s = this[kStream];
    if (!s) throw new TypeError("reader has been released");
    s._disturbed = true;
    if (s._chunks.length) return { value: s._chunks.shift(), done: false };
    if (s._state === "errored") throw s._storedError;
    if (s._state === "closed") return { value: undefined, done: true };
    s._maybePull(true);
    if (s._chunks.length) return { value: s._chunks.shift(), done: false };
    if (s._state === "errored") throw s._storedError;
    if (s._state === "closed") return { value: undefined, done: true };
    return { pending: true };
  }
  releaseLock() {
    const s = this[kStream];
    if (!s) return;
    if (this._readRequests.length) throw new TypeError("cannot release a reader with pending reads");
    s._reader = null;
    this[kStream] = null;
  }
  cancel(reason) {
    const s = this[kStream];
    if (!s) return Promise.reject(new TypeError("reader has been released"));
    // Cancel goes through the stream, but the reader keeps the lock per spec; drop it here so the
    // simple buffered model doesn't wedge.
    s._reader = null;
    this[kStream] = null;
    return s.cancel(reason);
  }
  get closed() {
    if (!this._closedPromise) {
      this._closedPromise = new Promise((res, rej) => {
        this._closedResolve = res;
        this._closedReject = rej;
      });
      const s = this[kStream];
      if (!s || s._state === "closed") this._closedResolve(undefined);
      else if (s._state === "errored") this._closedReject(s._storedError);
      else s._source[kWatchClosed]?.(s._controller);
    }
    return this._closedPromise;
  }
}

class ReadableStream {
  static _fromSyncReader(read) {
    const stream = new ReadableStream({
      // Keep the controller path for synchronous body draining.
      pull(controller) {
        const chunk = read();
        if (chunk === null) controller.close();
        else controller.enqueue(chunk);
      },
      cancel() { read(true); },
    });
    stream[kSyncRead] = read;
    return stream;
  }
  constructor(underlyingSource = {}, _strategy = {}) {
    underlyingSource = underlyingSource || {};
    this._chunks = [];
    this._state = "readable"; // 'readable' | 'closed' | 'errored'
    this._storedError = undefined;
    this._disturbed = false; // read from or canceled
    this._reader = null;
    this._source = underlyingSource;
    this._pulling = false; // a `pull` call has not settled yet
    this._pullAgain = false; // more demand arrived meanwhile
    this._isBytes = underlyingSource.type === "bytes";
    this._controller = this._isBytes
      ? new ReadableByteStreamController(this)
      : new ReadableStreamDefaultController(this);
    const start = underlyingSource.start;
    if (typeof start === "function") start.call(underlyingSource, this._controller); // sync start only
  }
  // Per spec, `pull` is not called again until the previous call settles, and a failing one errors
  // the stream a microtask later. `sync` (body draining) waits for neither.
  _maybePull(sync = false) {
    if (this._state !== "readable") return;
    if (this._pulling) {
      this._pullAgain = true;
      return;
    }
    const pull = this._source.pull;
    if (typeof pull !== "function") return;
    this._pulling = true;
    this._pullAgain = false;
    // Hand a byte source a byobRequest over the view of the read it is serving.
    const view = this._reader?._readRequests[0]?.view;
    if (view) this._controller._byobRequest = new ReadableStreamBYOBRequest(this._controller, view);
    let pulled;
    try {
      pulled = pull.call(this._source, this._controller);
    } catch (e) {
      if (sync) this._controller.error(e);
      else pulled = Promise.reject(e);
    }
    if (sync) this._pulling = false;
    Promise.resolve(pulled).then(
      () => {
        if (sync) return;
        this._pulling = false;
        if (view) this._controller._byobRequest = null;
        if (this._pullAgain && this._reader?._readRequests.length) this._maybePull();
      },
      (e) => this._controller.error(e),
    );
  }
  _fulfillReads() {
    const reader = this._reader;
    if (!reader) return;
    while (reader._readRequests.length) {
      const req = reader._readRequests[0];
      if (this._chunks.length) {
        reader._readRequests.shift();
        // A BYOB read request carries the target view to fill; a default read takes the chunk.
        req.resolve(req.view ? { value: fillFromQueue(this, req.view), done: false } : { value: this._chunks.shift(), done: false });
      } else if (this._state === "closed") {
        reader._readRequests.shift();
        req.resolve(req.view ? { value: transferByobView(req.view, 0), done: true } : { value: undefined, done: true });
      } else if (this._state === "errored") {
        reader._readRequests.shift().reject(this._storedError);
      } else {
        this._maybePull();
        break;
      }
    }
    if (this._state === "closed" && reader._closedResolve) reader._closedResolve(undefined);
    else if (this._state === "errored" && reader._closedReject) reader._closedReject(this._storedError);
  }
  getReader(options = {}) {
    if (options && options.mode === "byob") {
      if (!this._isBytes) throw new TypeError("BYOB readers require a byte stream (type: 'bytes')");
      return new ReadableStreamBYOBReader(this);
    }
    return new ReadableStreamDefaultReader(this);
  }
  get locked() {
    return this._reader !== null;
  }
  cancel(reason) {
    if (this.locked) return Promise.reject(new TypeError("cannot cancel a locked stream"));
    this._disturbed = true;
    // A closed controller can still have buffered chunks. Cancellation
    // discards them even when there is no live source left to notify.
    this._chunks = [];
    if (this._state === "closed") return Promise.resolve();
    if (this._state === "errored") return Promise.reject(this._storedError);
    this._state = "closed";
    const cancel = this._source.cancel;
    try {
      if (typeof cancel === "function") {
        return Promise.resolve(cancel.call(this._source, reason)).then(() => undefined);
      }
    } catch (e) {
      return Promise.reject(e);
    }
    return Promise.resolve(undefined);
  }
  async pipeTo(dest, options = {}) {
    const signal = options.signal;
    if (signal !== undefined && !(signal instanceof AbortSignal)) {
      throw new TypeError("signal must be an AbortSignal");
    }
    const reader = this.getReader();
    let writer;
    // Let the remaining synchronous abort listeners satisfy an outstanding
    // read. Otherwise wake just this pipe's read without consuming a chunk.
    const interruptRead = () => queueMicrotask(() => {
      const pending = reader._readRequests.shift();
      if (pending) pending.resolve({ done: true });
    });
    try {
      writer = dest.getWriter();
      this._disturbed = true; // Even when nothing is read below.
      signal?.addEventListener("abort", interruptRead);
      // Inspect the destination before the first read can dequeue a chunk.
      if (dest._state === "closed" || dest._state === "errored" || dest._state === "erroring") {
        const reason = dest._state === "closed"
          ? new TypeError("WritableStream is already closed") : dest._storedError;
        if (!options.preventCancel) await reader.cancel(reason);
        throw reason;
      }
      while (!signal?.aborted) {
        const { value, done } = await reader.read();
        if (done) break;
        await writer.write(value);
      }
      if (signal?.aborted) {
        if (!options.preventCancel) await reader.cancel(signal.reason);
        throw signal.reason;
      }
      if (!options.preventClose) await writer.close();
    } catch (e) {
      if (writer && dest._state === "writable" && !options.preventAbort) {
        await writer.abort(e).catch(() => {});
      }
      throw e;
    } finally {
      signal?.removeEventListener("abort", interruptRead);
      reader.releaseLock();
      if (writer) writer.releaseLock();
    }
  }
  pipeThrough(transform, options = {}) {
    if (!transform || !transform.writable || !transform.readable) {
      throw new TypeError("pipeThrough expects { readable, writable }");
    }
    // Pump into the writable side; hand back the readable side immediately.
    this.pipeTo(transform.writable, options).catch(() => {});
    return transform.readable;
  }
  // Split into two independent streams. Both share one underlying reader, which reads one chunk at
  // a time and gives it to both branches (default streams share chunk references, per spec).
  tee() {
    const reader = this.getReader();
    let reading = false;
    const pull = () => {
      if (reading) return;
      reading = true;
      reader.read().then(
        ({ value, done }) => {
          reading = false;
          for (const { _state, _controller } of branches) {
            if (_state !== "readable") continue; // canceled
            if (done) _controller.close();
            else _controller.enqueue(value);
          }
          if (branches.some((b) => b._reader?._readRequests.length)) pull();
        },
        () => {}, // reported through `closed` below
      );
    };
    // The first cancellation waits for the sibling or for the source to finish.
    let settle;
    const canceled = new Promise((resolve) => { settle = resolve; });
    const reasons = [];
    const branches = [0, 1].map((index) => new ReadableStream({
      pull,
      cancel(reason) {
        reasons[index] = reason;
        if (Object.hasOwn(reasons, 1 - index)) settle(reader.cancel(reasons));
        return canceled;
      },
    }));
    reader.closed.then(() => settle(), (e) => {
      branches.forEach((b) => b._controller.error(e));
      settle();
    });
    return branches;
  }
  values(options = {}) {
    const reader = this.getReader();
    const preventCancel = !!(options && options.preventCancel);
    return {
      next() {
        return reader.read().then((r) => {
          if (r.done) reader.releaseLock();
          return r;
        });
      },
      return(value) {
        if (!preventCancel) reader.cancel(value);
        else reader.releaseLock();
        return Promise.resolve({ value, done: true });
      },
      [Symbol.asyncIterator]() {
        return this;
      },
    };
  }
}
ReadableStream.prototype[Symbol.asyncIterator] = ReadableStream.prototype.values;

globalThis.ReadableStream = ReadableStream;
globalThis.ReadableStreamDefaultReader = ReadableStreamDefaultReader;
globalThis.ReadableStreamDefaultController = ReadableStreamDefaultController;
globalThis.ReadableStreamBYOBReader = ReadableStreamBYOBReader;
globalThis.ReadableByteStreamController = ReadableByteStreamController;
globalThis.ReadableStreamBYOBRequest = ReadableStreamBYOBRequest;
