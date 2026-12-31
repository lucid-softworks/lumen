// Headers/Request/Response + fetch over the native __http.request op. Network reads are lazy. A body
// can be consumed once, either through `text()`/`json()`/… or by reading its `.body` ReadableStream
// (see streams.js). The two share one "consumed" flag.

const headerFields = new WeakMap();
// Keep the original field sequence for the HTTP bridge, independently of
// the combined map used by public Headers methods.
const rawHeaderFields = new WeakMap();

// Convert a headers init to a list of string entries, reading each member of it once.
function headerEntries(init) {
  if (init === null || (typeof init !== "object" && typeof init !== "function")) {
    throw new TypeError("Headers: expected a record or an iterable of pairs");
  }
  const method = init[Symbol.iterator];
  if (method == null) return Object.keys(init).map((k) => [k, String(init[k])]);
  let iterate = method;
  const fields = headerFields.get(init);
  if (fields && method === headersIterator) {
    // The default iterator calls entries(). Respect an override without reading
    // a user-defined entries getter a second time.
    iterate = init.entries;
    if (iterate === headersEntries) return headerWirePairs(fields, true);
  }
  const pairs = { [Symbol.iterator]: () => Reflect.apply(iterate, init, []) };
  const entries = [];
  for (const pair of pairs) {
    if (pair === null || (typeof pair !== "object" && typeof pair !== "function")) {
      throw new TypeError("Headers: init pair must be an iterable object");
    }
    // Convert each item before reading the next: reading that one can change this one.
    const entry = [];
    for (const item of pair) entry.push(String(item));
    entries.push(entry);
  }
  return entries;
}

// Iterators keep a position in the live sorted list. Share the sorted names
// until a mutation changes membership, but read each value at the time of next().
const sortedHeaderNames = new WeakMap();
const headerIteratorPrototype = Object.create(Iterator.prototype, {
  [Symbol.toStringTag]: { value: "Headers Iterator", configurable: true },
});
function headerIterator(map, kind) {
  let index = 0;
  return {
    __proto__: headerIteratorPrototype,
    next() {
      let sorted = sortedHeaderNames.get(map);
      // Size catches additions. Deletion invalidates explicitly because
      // delete followed by append can restore the old size with new names.
      if (!sorted || sorted.names.length !== map.size) {
        const names = [...map.keys()].sort();
        sorted = { names, cookieIndex: names.indexOf("set-cookie") };
        sortedHeaderNames.set(map, sorted);
      }
      // Each cookie occupies a position in the live list. Recompute the
      // offset on every step because set/append can change only its length.
      const { names, cookieIndex } = sorted;
      let position = index;
      if (cookieIndex >= 0 && index >= cookieIndex) {
        const count = map.get("set-cookie").values.length;
        position = Math.max(cookieIndex, index - count + 1);
      }
      if (position >= names.length) return { value: undefined, done: true };
      const key = names[position];
      const field = map.get(key);
      const value = key === "set-cookie" ? field.values[index - cookieIndex] : field.value;
      index++;
      return { value: kind === "keys" ? key : kind === "values" ? value : [key, value], done: false };
    },
  };
}

// Keep insertion order and spelling. Copies and node:http preserve each
// Set-Cookie field, while fetch sends a single combined request field.
function headerWirePairs(fields, separateCookies) {
  const pairs = [];
  for (const [key, { name, value, values }] of fields) {
    if (separateCookies && key === "set-cookie") {
      for (const cookie of values) pairs.push([name, cookie]);
    } else pairs.push([name, value]);
  }
  return pairs;
}

// The headers of a redirect or error response can't be changed.
const immutableHeaders = new WeakSet();
function withImmutableHeaders(response) {
  immutableHeaders.add(response.headers);
  return response;
}
function checkHeadersMutable(headers) {
  if (immutableHeaders.has(headers)) throw new TypeError("immutable");
}

function appendHeaderField(map, name, value, key) {
  const existing = map.get(key);
  if (!existing) {
    map.set(key, { name, value, values: [value] });
    return;
  }
  const values = [...existing.values, value];
  map.set(key, {
    name: existing.name,
    value: values.join(key === "cookie" ? "; " : ", "),
    values,
  });
}

class Headers {
  constructor(init) {
    uncloneableObjects.add(this);
    Object.defineProperty(this, "_map", { value: new Map(), writable: true, configurable: true });
    headerFields.set(this, this._map);
    rawHeaderFields.set(this, []);
    if (init === undefined) return;
    for (const entry of headerEntries(init)) {
      if (entry.length !== 2) throw new TypeError("Headers: init pair needs two items");
      this.append(entry[0], entry[1]);
    }
  }
  append(name, value) {
    name = String(name);
    const key = __http.headerName(name);
    value = __http.headerValue(String(value));
    checkHeadersMutable(this);
    rawHeaderFields.get(this).push([name, value]);
    appendHeaderField(this._map, name, value, key);
  }
  delete(name) {
    name = __http.headerName(String(name));
    checkHeadersMutable(this);
    if (this._map.delete(name)) {
      sortedHeaderNames.delete(this._map);
      rawHeaderFields.set(this, rawHeaderFields.get(this).filter(([key]) => key.toLowerCase() !== name));
    }
  }
  get(name) {
    const hit = this._map.get(__http.headerName(String(name)));
    return hit ? hit.value : null;
  }
  getSetCookie() {
    const field = this._map.get("set-cookie");
    return field ? [...field.values] : [];
  }
  has(name) {
    return this._map.has(__http.headerName(String(name)));
  }
  set(name, value) {
    name = String(name);
    const key = __http.headerName(name);
    value = __http.headerValue(String(value));
    checkHeadersMutable(this);
    const pairs = rawHeaderFields.get(this);
    if (this._map.has(key)) {
      // Like Map.set, replace in place rather than moving the field to the end.
      let replaced = false;
      rawHeaderFields.set(this, pairs.flatMap(pair => {
        if (pair[0].toLowerCase() !== key) return [pair];
        if (replaced) return [];
        replaced = true;
        return [[name, value]];
      }));
    } else pairs.push([name, value]);
    this._map.set(key, { name, value, values: [value] });
  }
  forEach(fn, thisArg) {
    for (const [k, v] of this) fn.call(thisArg, v, k, this);
  }
  entries() { return headerIterator(this._map, "entries"); }
  keys() { return headerIterator(this._map, "keys"); }
  values() { return headerIterator(this._map, "values"); }
  [Symbol.iterator]() {
    return this.entries();
  }
  [Symbol.for("nodejs.util.inspect.custom")](depth, options, inspect) {
    const fields = Object.fromEntries(headerWirePairs(this._map));
    return "Headers " + inspect(fields, { ...options, depth });
  }
  _pairs() {
    return [...this].map(([k, v]) => [k, v]);
  }
  // Return a snapshot of the wire fields without regrouping repeated names.
  _wirePairs() {
    return rawHeaderFields.get(this).map(([name, value]) => [name, value]);
  }
}

const headersIterator = Headers.prototype[Symbol.iterator];
const headersEntries = Headers.prototype.entries;
const requestRedirects = new WeakMap();

const kRequestMode = Symbol("requestMode");
const kRequestCache = Symbol("requestCache");
const kCredentials = Symbol("requestCredentials");
const kNetwork = Symbol("networkBody");
const kIntegrity = Symbol("integrity");
const requestSignals = new WeakMap();

function createRequestSignal(request) {
  const signal = new AbortSignal(kSignalCreate);
  requestSignals.set(request, signal);
  return signal;
}

// Clones share the read promise at their current position. A branch only
// retains chunks that it has not passed yet. Observing closed can also start a read.
function networkStream(owner) {
  let pending = Promise.resolve();
  const signal = owner[kNetwork].signal;
  let onAbort;
  function detach() {
    if (onAbort) signal.removeEventListener("abort", onAbort);
    onAbort = undefined;
  }
  function release() {
    detach();
    const cursor = owner[kNetwork];
    owner[kNetwork] = null;
    if (cursor && !cursor.shared && !cursor.result) cursor.read();
  }
  function readCursor(cursor) {
    if (!cursor.result) {
      cursor.result = new Promise(cursor.read).then(([bytes, read]) =>
        [bytes, read ? {read, signal, shared: cursor.shared} : null]);
    }
    return cursor.result;
  }
  return new ReadableStream({
    // Observe transport errors without disturbing the body or stealing a
    // chunk from read(). Bound speculative reads when nobody consumes it.
    async [kWatchClosed](controller) {
      let cursor = owner[kNetwork];
      let budget = 64 * 1024;
      try {
        while (cursor && budget > 0) {
          const [bytes, next] = await readCursor(cursor);
          if (!owner[kNetwork]) {
            if (next && !next.shared && !next.result) next.read();
            return;
          }
          if (!next && !bytes.length && owner[kNetwork] === cursor) {
            detach();
            controller.close();
          }
          budget -= bytes.length;
          cursor = next;
        }
      } catch (error) {
        if (!owner[kNetwork]) return;
        detach();
        owner[kNetwork] = null;
        controller.error(error);
      }
    },
    start(controller) {
      if (!signal) return;
      onAbort = () => {
        release();
        controller.error(signal.reason);
      };
      if (signal.aborted) onAbort();
      else signal.addEventListener("abort", onAbort);
    },
    pull(controller) {
      owner[kConsumed] = true;
      pending = pending.then(async () => {
        const cursor = owner[kNetwork];
        if (!cursor) return;
        try {
          const [bytes, next] = await readCursor(cursor);
          if (!owner[kNetwork]) {
            // Cancellation may race with the native read returning a continuation.
            if (next && !next.shared) next.read();
            return;
          }
          owner[kNetwork] = next;
          if (bytes.length) controller.enqueue(cursor.shared ? bytes.slice() : bytes);
          if (!next) {
            detach();
            controller.close();
          }
        } catch (error) {
          if (!owner[kNetwork]) return;
          detach();
          owner[kNetwork] = null;
          controller.error(error);
        }
      });
      return pending;
    },
    cancel() {
      owner[kConsumed] = true;
      release();
    },
  });
}

async function consumeBodyStream(stream) {
  const reader = stream.getReader();
  const parts = [];
  let size = 0;
  for (;;) {
    const {value, done} = await reader.read();
    if (done) break;
    const chunk = chunkBytes(value);
    size += chunk.length;
    parts.push(chunk);
  }
  if (parts.length === 1) return parts[0];
  const out = new Uint8Array(size);
  let offset = 0;
  for (const part of parts) {
    out.set(part, offset);
    offset += part.length;
  }
  return out;
}

const kConsumed = Symbol("bodyConsumed");
const kBodyStream = Symbol("bodyStream");
// A user-supplied ReadableStream body, kept un-drained until the body is actually consumed or
// sent. Draining at construction would break feature-detection code (e.g. ky) that builds — but
// never sends — a `new Request(url, { body: new ReadableStream() })` just to probe support.
const kSourceStream = Symbol("bodySourceStream");

// Set `owner`'s body from a BodyInit, and (per spec) a default Content-Type when the body implies
// one and none is already set. A ReadableStream is stored, not drained (see kSourceStream).
function initBody(owner, body) {
  let contentType;
  if (body instanceof ReadableStream) {
    owner[kSourceStream] = body;
    owner._bodyBytes = undefined;
  } else if (body instanceof Blob) {
    owner._bodyBytes = body[kBlobBytes].slice();
    if (body.type) contentType = body.type;
  } else if (body instanceof FormData) {
    const encoded = encodeFormData(body);
    owner._bodyBytes = encoded.bytes;
    contentType = encoded.contentType;
  } else if (typeof body === "string") {
    owner._bodyBytes = new TextEncoder().encode(body);
    contentType = "text/plain;charset=UTF-8";
  } else if (body instanceof URLSearchParams) {
    owner._bodyBytes = new TextEncoder().encode(formEncode(body._list));
    contentType = "application/x-www-form-urlencoded;charset=UTF-8";
  } else {
    owner._bodyBytes = toBodyBytes(body);
  }
  if (contentType && owner.headers && !owner.headers.has("content-type")) {
    owner.headers.set("content-type", contentType);
  }
}

// Buffered bytes are handed out without reading the `.body` stream over them, so bring that stream
// to the state a read to the end leaves it in. It stays locked, so a second read still fails.
function markStreamConsumed(stream) {
  stream._disturbed = true;
  stream._chunks = [];
  stream._state = "closed";
  stream.getReader();
}

function consumeBufferedBody(owner) {
  if (owner[kBodyStream]?.locked) throw new TypeError("body is locked");
  owner[kConsumed] = true;
  if (owner[kBodyStream]) markStreamConsumed(owner[kBodyStream]);
  return owner._bodyBytes || new Uint8Array(0);
}

function bodyMixin(proto) {
  proto.text = async function () {
    return new TextDecoder().decode(await this._consume());
  };
  proto.json = async function () {
    return JSON.parse(await this.text());
  };
  proto.arrayBuffer = async function () {
    const bytes = await this._consume();
    return bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength);
  };
  proto.bytes = async function () {
    return this._consume();
  };
  proto.blob = async function () {
    const bytes = await this._consume();
    const type = (this.headers && this.headers.get("content-type")) || "";
    return new Blob([bytes], { type });
  };
  proto.formData = async function () {
    const ct = (this.headers && this.headers.get("content-type")) || "";
    if (ct.startsWith("application/x-www-form-urlencoded")) {
      const form = new FormData();
      for (const [k, v] of new URLSearchParams(await this.text())) form.append(k, v);
      return form;
    }
    const m = /boundary=([^;]+)/i.exec(ct);
    if (ct.startsWith("multipart/form-data") && m) {
      return decodeMultipart(await this._consume(), m[1].trim().replace(/^"|"$/g, ""));
    }
    throw new TypeError(`formData(): unsupported content-type '${ct}'`);
  };
  proto._consume = async function () {
    if (this[kConsumed]) throw new TypeError("body already consumed");
    if (this[kNetwork] !== undefined || this[kSourceStream] !== undefined) {
      const stream = this[kSourceStream] ?? this.body;
      if (stream.locked) throw new TypeError("body is locked");
      this[kConsumed] = true;
      return consumeBodyStream(stream);
    }
    return consumeBufferedBody(this);
  };
  // Buffer a deferred stream for callers that still require synchronous bytes (clone/send).
  proto._materialize = function () {
    if (this[kSourceStream] !== undefined) {
      this._bodyBytes = drainStreamSync(this[kSourceStream]);
      this[kSourceStream] = undefined;
    }
  };
  Object.defineProperty(proto, "bodyUsed", {
    get() {
      return !!this[kConsumed];
    },
  });
  // `.body` is the user's ReadableStream if one was given (un-drained), else a stream over the
  // buffered bytes, or `null` when there is no body. The same stream instance is handed out on
  // repeated access (per spec); reading it consumes the body.
  Object.defineProperty(proto, "body", {
    configurable: true,
    get() {
      if (this[kNetwork] !== undefined) {
        if (!this[kBodyStream]) this[kBodyStream] = networkStream(this);
        return this[kBodyStream];
      }
      if (this[kSourceStream] !== undefined) return this[kSourceStream];
      if (this._bodyBytes === undefined) return null;
      if (this[kBodyStream] === undefined) {
        this[kBodyStream] = makeBodyStream(this);
        if (this[kConsumed]) markStreamConsumed(this[kBodyStream]);
      }
      return this[kBodyStream];
    },
  });
}

function toBodyBytes(body) {
  if (body === undefined || body === null) return undefined;
  if (typeof body === "string") return new TextEncoder().encode(body);
  if (body instanceof Uint8Array) return body;
  if (body instanceof ArrayBuffer) return new Uint8Array(body);
  if (ArrayBuffer.isView(body)) return new Uint8Array(body.buffer, body.byteOffset, body.byteLength);
  if (body instanceof ReadableStream) return drainStreamSync(body);
  if (body instanceof URLSearchParams) return new TextEncoder().encode(formEncode(body._list));
  return new TextEncoder().encode(String(body));
}

const typedArrayPrototype = Object.getPrototypeOf(Uint8Array.prototype);
const typedArrayGetter = (name) => Object.getOwnPropertyDescriptor(typedArrayPrototype, name).get;
const typedArrayKind = typedArrayGetter(Symbol.toStringTag);
const [chunkBuffer, chunkOffset, chunkLength] = ["buffer", "byteOffset", "byteLength"].map(typedArrayGetter);
const { apply: chunkApply } = Reflect;

// The bytes of a stream chunk. The intrinsic getters look at the typed array itself, so neither a
// changed prototype nor an own `length` can pass off another kind of view or another range.
function chunkBytes(chunk) {
  if (chunkApply(typedArrayKind, chunk, []) !== "Uint8Array") {
    throw new TypeError("a body ReadableStream chunk must be a Uint8Array");
  }
  return new Uint8Array(
    chunkApply(chunkBuffer, chunk, []),
    chunkApply(chunkOffset, chunk, []),
    chunkApply(chunkLength, chunk, []),
  );
}

// Synchronous clone/send paths can only materialize chunks that are already available.
function drainStreamSync(stream) {
  if (stream.locked) throw new TypeError("cannot construct a body from a locked ReadableStream");
  const reader = stream.getReader();
  const parts = [];
  let total = 0;
  for (;;) {
    const r = reader._readSync();
    if (r.pending) {
      throw new TypeError("a body ReadableStream must produce its data synchronously in this runtime");
    }
    if (r.done) break;
    const chunk = chunkBytes(r.value);
    parts.push(chunk);
    total += chunk.length;
  }
  reader.releaseLock();
  if (parts.length === 1) return parts[0];
  const out = new Uint8Array(total);
  let off = 0;
  for (const p of parts) {
    out.set(p, off);
    off += p.length;
  }
  return out;
}

// The `.body` ReadableStream for a Request/Response: it lazily hands out the buffered bytes as a
// single chunk (marking the body consumed, shared with `text()`/`json()`), or is empty when there
// is no body.
function makeBodyStream(owner) {
  return new ReadableStream({
    type: "bytes",
    pull(controller) {
      if (owner[kConsumed]) {
        controller.error(new TypeError("body already consumed"));
        return;
      }
      owner[kConsumed] = true;
      const bytes = owner._bodyBytes;
      if (bytes && bytes.length) controller.enqueue(bytes);
      controller.close();
    },
  });
}

// Only a Request delivered by serve (or a copy derived from it) can
// carry the one-shot upgrade capability. Headers alone are insufficient.
const serverConnections = new WeakMap();
// The HTTP parser supplies an uppercase method, validated header pairs and
// optional Uint8Array. No public RequestInit dictionary or source Request is
// involved, so initialize its default slots directly.
function makeServerRequest(url, method, pairs, body) {
  if (method === "CONNECT" || method === "TRACE" || method === "TRACK") {
    throw new TypeError("forbidden request method");
  }
  const request = Object.create(Request.prototype);
  uncloneableObjects.add(request);
  request.url = new URL(url).href;
  request.method = method;
  request.headers = new Headers();
  const fields = headerFields.get(request.headers);
  rawHeaderFields.set(request.headers, pairs);
  for (let i = 0; i < pairs.length; i++) {
    const pair = pairs[i];
    appendHeaderField(fields, pair[0], pair[1], pair[0].toLowerCase());
  }
  request._bodyBytes = body;
  requestRedirects.set(request, "follow");
  request[kIntegrity] = "";
  request[kCredentials] = "same-origin";
  request[kRequestMode] = "cors";
  request[kRequestCache] = "default";
  request[kConsumed] = false;
  return request;
}

class Request {
  constructor(input, init = {}) {
    uncloneableObjects.add(this);
    init = init && typeof init === "object" ? init : {};
    const { signal } = init;
    let sourceSignal = signal;
    if (signal !== undefined && signal !== null && !abortSignals.has(signal)) {
      throw new TypeError("Request signal must be an AbortSignal");
    }
    if (input instanceof Request) {
      // A prototype lookalike or Proxy has no Request internal slots. Reject
      // rather than silently reset an inherited manual/error redirect policy.
      if (!requestRedirects.has(input)) throw new TypeError("Invalid Request receiver");
      this.url = input.url;
      this.method = init.method ? String(init.method).toUpperCase() : input.method;
      this.headers = new Headers(init.headers || input.headers);
      if ("body" in init) {
        initBody(this, init.body);
      } else {
        // Inherit the source request's body (its deferred stream, if any).
        this._bodyBytes = input._bodyBytes;
        this[kSourceStream] = input[kSourceStream];
      }
      if (signal === undefined) sourceSignal = input.signal;
    } else {
      this.url = new URL(input).href;
      this.method = init.method ? String(init.method).toUpperCase() : "GET";
      this.headers = new Headers(init.headers);
      initBody(this, init.body);
    }
    const redirect = init.redirect;
    const redirectMode = redirect === undefined
      ? (requestRedirects.get(input) ?? "follow")
      : String(redirect);
    if (!["follow", "error", "manual"].includes(redirectMode)) {
      throw new TypeError("invalid request redirect mode");
    }
    requestRedirects.set(this, redirectMode);
    const integrity = init.integrity;
    this[kIntegrity] = integrity === undefined
      ? (input instanceof Request ? input[kIntegrity] : "")
      : String(integrity);
    if (["CONNECT", "TRACE", "TRACK"].includes(this.method)) {
      throw new TypeError("forbidden request method");
    }
    const credentials = init.credentials;
    this[kCredentials] = credentials === undefined
      ? (input instanceof Request ? input[kCredentials] : "same-origin")
      : String(credentials);
    if (!["omit", "same-origin", "include"].includes(this[kCredentials])) {
      throw new TypeError("invalid request credentials");
    }
    const mode = init.mode;
    this[kRequestMode] = mode === undefined
      ? (input instanceof Request ? input[kRequestMode] : "cors")
      : String(mode);
    if (!["cors", "same-origin", "no-cors"].includes(this[kRequestMode])) {
      throw new TypeError("invalid request mode");
    }
    const cache = init.cache;
    this[kRequestCache] = cache === undefined
      ? (input instanceof Request ? input[kRequestCache] : "default")
      : String(cache);
    if (!["default", "no-store", "reload", "no-cache", "force-cache", "only-if-cached"].includes(this[kRequestCache])) {
      throw new TypeError("invalid request cache mode");
    }
    if (this[kRequestCache] === "only-if-cached" && this[kRequestMode] !== "same-origin") {
      throw new TypeError("'only-if-cached' can be set only with 'same-origin' mode");
    }
    if (this[kRequestMode] === "no-cors") {
      if (!["GET", "HEAD", "POST"].includes(this.method) || this[kSourceStream] !== undefined) {
        throw new TypeError("unsupported method or streaming body for no-cors mode");
      }
    }
    if (
      (this.method === "GET" || this.method === "HEAD") &&
      (this._bodyBytes !== undefined || this[kSourceStream] !== undefined)
    ) {
      throw new TypeError(`${this.method} request cannot have a body`);
    }
    if (abortSignals.has(sourceSignal)) requestSignals.set(this, followAbortSignal(sourceSignal));
    this[kConsumed] = false;
    const source = input instanceof Request ? input : init instanceof Request ? init : null;
    const conn = source && serverConnections.get(source);
    if (conn && this.url === conn.url && this.method === conn.method &&
        this.headers.get("sec-websocket-key") === conn.key) {
      serverConnections.set(this, conn);
    }
  }
  get duplex() {
    if (!(this instanceof Request)) throw new TypeError("Invalid Request receiver");
    return "half";
  }
  // Without a source the signal is created on first read, because most served requests never use it.
  get signal() {
    if (!requestRedirects.has(this)) throw new TypeError("Invalid Request receiver");
    const existing = requestSignals.get(this);
    if (existing) return existing;
    const signal = createRequestSignal(this);
    const conn = serverConnections.get(this);
    if (conn?.request === this) __watchDisconnect(conn);
    return signal;
  }
  get integrity() { return this[kIntegrity]; }
  get redirect() {
    const mode = requestRedirects.get(this);
    if (mode === undefined) throw new TypeError("Invalid Request receiver");
    return mode;
  }
  get credentials() {
    return this[kCredentials];
  }
  get cache() { return this[kRequestCache]; }
  get mode() {
    return this[kRequestMode];
  }
  clone() {
    if (this[kConsumed] && (this._bodyBytes !== undefined || this[kSourceStream] !== undefined)) {
      throw new TypeError("cannot clone a used Request");
    }
    this._materialize(); // can't tee a deferred stream; buffer it, then both share the bytes
    return new Request(this, {
      method: this.method,
      mode: this[kRequestMode],
      cache: this[kRequestCache],
      credentials: this[kCredentials],
      headers: this.headers,
      body: this._bodyBytes,
      signal: this.signal,
      integrity: this[kIntegrity],
    });
  }
}
Object.defineProperty(Request.prototype, "duplex", { enumerable: true });
Object.defineProperty(Request.prototype, "redirect", { enumerable: true });
Object.defineProperty(Request.prototype, "signal", { enumerable: true });
bodyMixin(Request.prototype);

// The constructor accepts only 200 to 599, but a server can send any status up to 999.
function receivedResponse(body, init) {
  if (!(init.status > 599)) return new Response(body, init);
  const response = new Response(body, { ...init, status: 200 });
  response.status = init.status;
  return response;
}

class Response {
  constructor(body = null, init = {}) {
    uncloneableObjects.add(this);
    init = init && typeof init === "object" ? init : {};
    // Read and convert each member once, in WebIDL dictionary order: they can be getters, which can
    // also change the headers record.
    const { headers } = init;
    const entries = headers === undefined ? undefined : headerEntries(headers);
    // A dictionary member set to `undefined` counts as absent (WebIDL), so `{ status: undefined }`
    // takes the default 200 rather than coercing to `Number(undefined)` → NaN.
    const { status } = init;
    this.status = status !== undefined ? Number(status) : 200;
    const { statusText } = init;
    this.statusText = statusText !== undefined ? String(statusText) : "";
    if (this.status < 200 || this.status > 599) {
      throw new RangeError(`invalid response status ${this.status}`);
    }
    if (/[^\t\x20-\x7e\x80-\xff]/.test(this.statusText)) {
      throw new TypeError("invalid response statusText");
    }
    if (body != null && [204, 205, 304].includes(this.status)) {
      throw new TypeError("response status cannot have a body");
    }
    this.headers = new Headers(entries);
    this.url = "";
    this.redirected = false;
    initBody(this, body);
    this[kConsumed] = false;
  }
  get ok() {
    return this.status >= 200 && this.status < 300;
  }
  clone() {
    if (this[kConsumed]) throw new TypeError("cannot clone a used Response");
    if (this.type === "error" && this.status === 0) return Response.error();
    this._materialize();
    const r = receivedResponse(this._bodyBytes, {
      status: this.status,
      statusText: this.statusText,
      headers: this.headers,
    });
    if (this[kNetwork]) {
      if (this.body.locked) throw new TypeError("body is locked");
      this[kNetwork].shared = true;
      r[kNetwork] = this[kNetwork];
    }
    r.url = this.url;
    r.redirected = this.redirected;
    return immutableHeaders.has(this.headers) ? withImmutableHeaders(r) : r;
  }
  static json(data, init) {
    const r = new Response(JSON.stringify(data), init);
    if (!r.headers.has("content-type")) r.headers.set("content-type", "application/json");
    return r;
  }
  static redirect(url, status = 302) {
    if (arguments.length === 0) {
      throw new TypeError("Response.redirect: 1 argument required, but 0 found.");
    }
    url = `${url}`;
    status = Number(status) & 0xffff;
    const location = new URL(url).href;
    if (![301, 302, 303, 307, 308].includes(status)) {
      throw new RangeError(`Invalid status code ${status}`);
    }
    return withImmutableHeaders(new Response(null, { status, headers: { location } }));
  }
  static error() {
    const r = new Response(null, { status: 200 });
    r.status = 0;
    r.type = "error";
    return withImmutableHeaders(r);
  }
}
bodyMixin(Response.prototype);

// Compare only entries using the strongest supported algorithm. Buffer
// before exposing a response and leave the verified bytes unread for callers.
async function verifyIntegrity(response, metadata) {
  let strongest = 0;
  const expected = [];
  for (const entry of metadata.split(/[\t\n\f\r ]+/)) {
    const match = /^sha(256|384|512)-([A-Za-z0-9+/_-]+={0,2})(?:\?.*)?$/.exec(entry);
    if (!match) continue;
    const strength = Number(match[1]);
    if (strength < strongest) continue;
    if (strength > strongest) expected.length = 0;
    strongest = strength;
    expected.push(match[2].replace(/-/g, "+").replace(/_/g, "/").replace(/=+$/, ""));
  }
  if (!strongest) return response;
  const network = response[kNetwork];
  const bytes = network ? await consumeBodyStream(networkStream(response)) : response._bodyBytes || new Uint8Array(0);
  const hash = strongest === 256 ? __crypto.sha256(bytes) : __crypto.integrityDigest(bytes, strongest === 384);
  const actual = btoa(String.fromCharCode(...hash)).replace(/=+$/, "");
  if (!expected.includes(actual)) {
    const error = new TypeError("fetch failed");
    error.cause = new Error("integrity mismatch");
    throw error;
  }
  if (network) {
    response[kNetwork] = undefined;
    response[kConsumed] = false;
    response._bodyBytes = bytes;
  }
  return response;
}

function fetch(input, init = {}) {
  return new Promise((resolve, reject) => {
    let request;
    try {
      request = new Request(input, init);
    } catch (e) {
      reject(e);
      return;
    }
    const dispatcher = init?.dispatcher;
    const signal = request.signal;
    if (signal && signal.aborted) {
      reject(signal.reason || new DOMException("The operation was aborted", "AbortError"));
      return;
    }
    // Set transport defaults on fetch's private Request, not the caller's Headers.
    if (!request.headers.has("accept-language")) request.headers.set("accept-language", "*");
    request.headers.set("sec-fetch-mode", request[kRequestMode]);
    const redirect = requestRedirects.get(request);
    const headerPairs = headerWirePairs(headerFields.get(request.headers),
      init?.[Symbol.for("lumen.http.separateCookies")] === true);
    let bodyBytes;
    try {
      request._materialize(); // drain a deferred stream body now that we're actually sending
      bodyBytes = request._bodyBytes;
    } catch (e) {
      reject(e);
      return;
    }
    let settled = false;
    let cancelDispatch;
    const onAbort = () => {
      if (settled) return;
      settled = true;
      const reason = signal.reason || new DOMException("The operation was aborted", "AbortError");
      reject(reason);
      if (cancelDispatch) cancelDispatch(reason);
    };
    if (signal) signal.addEventListener("abort", onAbort);

    function complete(response) {
      if (!request[kIntegrity]) {
        settled = true;
        if (signal) signal.removeEventListener("abort", onAbort);
        resolve(response);
        return;
      }
      verifyIntegrity(response, request[kIntegrity]).then(resolve, reject).finally(() => {
        settled = true;
        if (signal) signal.removeEventListener("abort", onAbort);
      });
    }
    // A supplied dispatcher owns the entire exchange. Never retry directly
    // on a dispatch error, since that can bypass the caller's connection policy.
    // This adapter handles one dispatch; only the built-in client follows redirects.
    if (dispatcher != null) {
      const chunks = [];
      let size = 0;
      let response;
      const finish = () => {
        settled = true;
        if (signal) signal.removeEventListener("abort", onAbort);
      };
      const fail = cause => {
        if (settled) return;
        finish();
        const error = new TypeError("fetch failed");
        error.cause = cause;
        reject(error);
      };
      const decode = value => typeof value === "string" ? value : new TextDecoder().decode(value);
      try {
        // A dispatcher receives the request target on the wire, including any empty query.
        const { origin, path, query } = __url.parse(request.url, undefined);
        dispatcher.dispatch({
          origin, path: path + query, method: request.method,
          headers: headerPairs.flat(), body: bodyBytes,
        }, {
          onConnect(abort) {
            cancelDispatch = abort;
            if (settled && signal?.aborted) abort(signal.reason);
          },
          onHeaders(status, raw, resume, statusText) {
            if (settled) return false;
            if (status < 200) return true;
            if (redirect === "error" && [301, 302, 303, 307, 308].includes(status)) {
              const cause = new Error("unexpected redirect");
              fail(cause);
              if (cancelDispatch) cancelDispatch(cause);
              return false;
            }
            try {
              const headers = [];
              for (let i = 0; i < raw.length; i += 2) headers.push([decode(raw[i]), decode(raw[i + 1])]);
              response = receivedResponse(null, { status, statusText, headers });
              response.url = request.url;
            } catch (error) { fail(error); }
            return true;
          },
          onData(chunk) {
            if (settled) return true;
            size += chunk.length;
            if (size > 32 * 1024 * 1024) {
              const error = new RangeError("response body exceeds 32 MiB");
              fail(error);
              if (cancelDispatch) cancelDispatch(error);
              return false;
            }
            chunks.push(new Uint8Array(chunk));
            return true;
          },
          onComplete() {
            if (settled) return;
            if (!response) return fail(new TypeError("dispatcher omitted response headers"));
            if (request.method !== "HEAD" && ![204, 205, 304].includes(response.status)) {
              const bytes = new Uint8Array(size);
              let offset = 0;
              for (const chunk of chunks) { bytes.set(chunk, offset); offset += chunk.length; }
              response._bodyBytes = bytes;
            }
            complete(response);
          },
          onError: fail,
        });
      } catch (error) { fail(error); }
      return;
    }

    if (request.url.startsWith("blob:")) {
      const blob = resolveBlobURL(request.url);
      if (!blob || request.method !== "GET") {
        if (signal) signal.removeEventListener("abort", onAbort);
        reject(new TypeError("Invalid Blob URL or request method"));
        return;
      }
      const response = new Response(blob, {headers: {"content-length": String(blob.size)}});
      response.url = request.url;
      complete(response);
      return;
    }
    const env = globalThis.process?.env;
    const proxy = env?.NODE_USE_ENV_PROXY === "1" && (env.http_proxy || env.HTTP_PROXY);
    __http.request(
      request.method,
      request.url,
      headerPairs,
      bodyBytes,
      (raw) => {
        if (settled) return; // aborted first
        const response = receivedResponse(null, {
          status: raw.status,
          statusText: raw.statusText,
          headers: raw.headers,
        });
        if (raw.readBody) response[kNetwork] = {read: raw.readBody, signal};
        response.url = raw.url;
        response.redirected = raw.redirected;
        complete(response);
      },
      (err) => {
        if (settled) return;
        settled = true;
        if (signal) signal.removeEventListener("abort", onAbort);
        reject(err instanceof Error ? err : new TypeError(String(err)));
      },
      init?.[Symbol.for("lumen.http.connectAddress")],
      proxy,
      proxy && (env.no_proxy ?? env.NO_PROXY ?? ""),
      redirect
    );
  });
}

Object.defineProperty(globalThis, "Headers", {
  value: Headers, writable: true, enumerable: false, configurable: true,
});
Object.defineProperty(globalThis, "Request", {
  value: Request, writable: true, enumerable: false, configurable: true,
});
Object.defineProperty(globalThis, "Response", {
  value: Response, writable: true, enumerable: false, configurable: true,
});
globalThis.fetch = fetch;
