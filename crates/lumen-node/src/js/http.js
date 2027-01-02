// node:http — a server built on Lumen.serve (the WinterCG fetch-style server from lumen-web).
// createServer(handler) returns a Server whose .listen() opens a Lumen.serve listener; each
// connection is adapted into node's (IncomingMessage, ServerResponse) pair and dispatched via the
// 'request' event, so Express and the Connect middleware ecosystem run unmodified.
//
// The adaptation is buffered end-to-end (Lumen.serve buffers bodies): the request body is pushed
// into the IncomingMessage Readable up front, and the ServerResponse Writable collects writes
// until end(), then hands one web Response back to Lumen.serve. The client side (http.request/get,
// + the https twins) is implemented too, buffered over the global fetch() — see the ClientRequest
// section below. Not supported (throws honestly): keep-alive/socket tuning (http.Agent is a no-op),
// trailers, Expect: 100-continue, HTTPS upgrades, incremental streaming. A served response has
// no socket, so its interim responses and trailers are validated and not sent.

const EventEmitter = __builtins.get("events");
const stream = __builtins.get("stream");
const { Readable, Writable } = stream;
const NetServer = __builtins.get("net").Server;

const STATUS_CODES = {
  100: "Continue", 101: "Switching Protocols", 102: "Processing", 103: "Early Hints",
  200: "OK", 201: "Created", 202: "Accepted", 203: "Non-Authoritative Information", 204: "No Content", 205: "Reset Content", 206: "Partial Content",
  300: "Multiple Choices", 301: "Moved Permanently", 302: "Found", 303: "See Other", 304: "Not Modified", 307: "Temporary Redirect", 308: "Permanent Redirect",
  400: "Bad Request", 401: "Unauthorized", 402: "Payment Required", 403: "Forbidden", 404: "Not Found", 405: "Method Not Allowed", 406: "Not Acceptable",
  408: "Request Timeout", 409: "Conflict", 410: "Gone", 411: "Length Required", 412: "Precondition Failed", 413: "Payload Too Large", 414: "URI Too Long",
  415: "Unsupported Media Type", 416: "Range Not Satisfiable", 417: "Expectation Failed", 418: "I'm a Teapot", 422: "Unprocessable Entity", 429: "Too Many Requests",
  500: "Internal Server Error", 501: "Not Implemented", 502: "Bad Gateway", 503: "Service Unavailable", 504: "Gateway Timeout", 505: "HTTP Version Not Supported",
};

const METHODS = ["ACL", "BIND", "CHECKOUT", "CONNECT", "COPY", "DELETE", "GET", "HEAD", "LINK", "LOCK", "MERGE", "MKACTIVITY", "MKCALENDAR", "MKCOL", "MOVE", "NOTIFY", "OPTIONS", "PATCH", "POST", "PROPFIND", "PROPPATCH", "PURGE", "PUT", "REBIND", "REPORT", "SEARCH", "SOURCE", "SUBSCRIBE", "TRACE", "UNBIND", "UNLINK", "UNLOCK", "UNSUBSCRIBE"];

// Node keeps the first occurrence of these fields unless explicitly asked
// to join duplicates. Fetch still exposes its combined field value.
const singleHeaders = new Set([
  "age", "authorization", "content-length", "content-type", "etag", "expires",
  "from", "host", "if-modified-since", "if-unmodified-since", "last-modified",
  "location", "max-forwards", "proxy-authorization", "referer", "retry-after",
  "server", "user-agent",
]);

function copyIncomingHeaders(message, headers, joinDuplicates) {
  const fields = headers._map;
  for (const [name, { value, values }] of fields) {
    if (name === "set-cookie") message.headers[name] = [...values];
    else message.headers[name] = !joinDuplicates && singleHeaders.has(name) ? values[0] : value;
  }
  for (const [name, value] of headers._wirePairs()) message.rawHeaders.push(name, value);
}

function IncomingMessage(socket) {
  Readable.call(this);
  this.httpVersion = "1.1";
  this.httpVersionMajor = 1;
  this.httpVersionMinor = 1;
  this.method = null;
  this.url = "";
  this.headers = {};
  this.rawHeaders = [];
  this.trailers = {};
  this.rawTrailers = [];
  this.aborted = false;
  this.complete = false;
  this.socket = socket || { remoteAddress: undefined, remotePort: undefined, encrypted: false };
  this.connection = this.socket;
}
defineMethods(IncomingMessage, class extends Readable {
  get headersDistinct() {
    if (this._distinct !== undefined) return this._distinct;
    const result = Object.create(null);
    for (let i = 0; i < this.rawHeaders.length; i += 2) {
      const name = this.rawHeaders[i].toLowerCase();
      (result[name] ??= []).push(this.rawHeaders[i + 1]);
    }
    return this._distinct = result;
  }
  set headersDistinct(value) { this._distinct = value; }
  setTimeout(_ms, cb) { if (cb) this.once("timeout", cb); return this; }
  destroy(err) { this.aborted = true; return super.destroy(err); }
});

// Upgrade replies arrive one raw field at a time.
function addUpgradeHeader(headers, name, value, joinDuplicates) {
  if (name === "set-cookie") (headers[name] ??= []).push(value);
  else if (!Object.hasOwn(headers, name)) headers[name] = value;
  else if (joinDuplicates || !singleHeaders.has(name)) headers[name] += (name === "cookie" ? "; " : ", ") + value;
}

// A response given a socket through assignSocket() frames HTTP/1.1 itself and writes to that
// socket. Server responses never do: Lumen.serve frames their collected body. Any other response
// renders its head at writeHead(), as in Node, even while it has no socket yet.
const NO_BYTES = new Uint8Array(0), LAST_CHUNK = Buffer.from("0\r\n\r\n"), CRLF = Buffer.from("\r\n");
const toBytes = (chunk, encoding) => chunk instanceof Uint8Array ? chunk : Buffer.from(String(chunk), encoding || "utf8");
function emitResponseClose(res) {
  if (res._closed) return;
  res.destroyed = res._closed = true;
  res.emit("close");
}
// The socket's 'close' listener. detachSocket() clears _httpMessage.
function onServerResponseClose() { if (this._httpMessage) emitResponseClose(this._httpMessage); }

// Build the status line and header block with Node's Date, Connection and body framing defaults.
function renderHead(res) {
  // Convert the status message once: the text checked is the text written.
  const reason = `${res.statusMessage}`;
  if (INVALID_HEADER_CHAR.test(reason)) {
    const err = new TypeError("Invalid character in statusMessage");
    err.code = "ERR_INVALID_CHAR";
    throw err;
  }
  const { req } = res;
  const { status, headers: pairs = [] } = res._sentHead ?? res._snapshotHead();
  const names = new Set(pairs.map(([name]) => name.toLowerCase()));
  const http10 = req?.httpVersionMajor < 1 || req?.httpVersionMinor < 1;
  res._hasBody = !(req?.method === "HEAD" || status < 200 || status === 204 || status === 304);
  let head = `HTTP/1.1 ${status} ${reason}\r\n`, hasChunked = false;
  for (const [name, value] of pairs) {
    head += `${name}: ${value}\r\n`;
    if (name.toLowerCase() === "transfer-encoding" && String(value).split(",").some((t) => t.split(";")[0].trim().toLowerCase() === "chunked")) hasChunked = true;
  }
  if (res.sendDate && !names.has("date")) head += `Date: ${new Date().toUTCString()}\r\n`;
  if (!names.has("connection")) head += `Connection: ${http10 || res.shouldKeepAlive === false ? "close" : "keep-alive"}\r\n`;
  res._chunked = res._hasBody && hasChunked;
  if (res._hasBody && !http10 && !names.has("transfer-encoding") && !names.has("content-length")) {
    if (res._soleChunk !== undefined && !names.has("trailer")) {
      head += `Content-Length: ${toBytes(res._soleChunk, res._soleEncoding).length}\r\n`;
    } else {
      head += "Transfer-Encoding: chunked\r\n";
      res._chunked = true;
    }
  }
  res._header = head + "\r\n";
}
function frameChunk(res, bytes) {
  if (res._chunked && bytes.length) return Buffer.concat([Buffer.from(bytes.length.toString(16) + "\r\n"), bytes, CRLF]);
  // The socket may be a plain Writable, which gets its chunks as they are.
  return Buffer.isBuffer(bytes) ? bytes : Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength);
}
// The chunk terminator with the block addTrailers() validated. Its values are latin1.
const lastChunk = (trailer) => trailer ? Buffer.from(`0\r\n${trailer}\r\n`, "latin1") : LAST_CHUNK;
// The last bytes of a response. _final() waits for the socket to take them.
function queueLast(res, bytes) {
  res.finished = true;
  res._wire.push([bytes, () => { res._endFlushed = true; res._afterEndFlushed?.(); }]);
}
// Queue what the response was given before it had a socket, so the caller can end or detach
// the socket as soon as assignSocket() returns.
function queueCollected(res) {
  const state = res._writableState;
  // Writes the Writable has not passed to _write() yet.
  const queued = [state.active, ...state.pending.slice(state.pendingIndex), ...state.corkBuffer]
    .filter((entry) => entry?.kind === "write");
  if (queued.length || state.ended) res._implicitHeader();
  if (!res.headersSent) return;
  if (!res._header) renderHead(res);
  if (res._hasBody) {
    for (const chunk of res._chunks) res._wire.push([frameChunk(res, chunk)]);
    for (const entry of queued) {
      const bytes = entry.chunk == null ? NO_BYTES : toBytes(entry.chunk, entry.encoding);
      res._wire.push([frameChunk(res, bytes), entry.cb]);
      entry.cb = null; // the socket write runs it
    }
  }
  if (state.ended) queueLast(res, res._chunked ? lastChunk(res._endTrailer) : NO_BYTES);
  else if (!res._wire.length && res._flushRequested) res._wire.push([NO_BYTES]);
  res._chunks = [];
}

function checkHeadersMutable(message, action = "set") {
  if (message.headersSent) {
    const err = new Error(`Cannot ${action} headers after they are sent to the client`);
    err.code = "ERR_HTTP_HEADERS_SENT";
    throw err;
  }
}

function checkHeaderNameType(name) {
  if (typeof name !== "string") {
    const err = new TypeError('The "name" argument must be of type string');
    err.code = "ERR_INVALID_ARG_TYPE";
    throw err;
  }
}

function removeHeader(message, name) {
  checkHeaderNameType(name);
  checkHeadersMutable(message, "remove");
  message._headers.delete(name.toLowerCase());
}

function setHeaders(message, fields) {
  checkHeadersMutable(message);
  if (!(fields instanceof Map || fields instanceof Headers)) {
    const err = new TypeError("headers must be a Map or Headers");
    err.code = "ERR_INVALID_ARG_TYPE";
    throw err;
  }
  const cookies = [];
  for (const [name, value] of fields) {
    if (fields instanceof Headers && name === "set-cookie") cookies.push(value);
    else message.setHeader(name, value);
  }
  if (cookies.length) message.setHeader("set-cookie", cookies);
  return message;
}

// Validated wire strings for each header record, kept out of the exposed _headers entries.
const validatedHeaders = new WeakMap();

function storeHeader(map, name, value) {
  validateHeaderName(name);
  const texts = validateHeaderTexts(name, value);
  const record = { name, value };
  validatedHeaders.set(record, { name, texts });
  map.set(name.toLowerCase(), record);
}

function getValidatedHeader(entry) {
  const validated = validatedHeaders.get(entry);
  if (validated) return validated;
  const name = entry?.name;
  validateHeaderName(name);
  const value = entry.value;
  return { name, texts: validateHeaderTexts(name, value) };
}

function appendHeader(message, name, value) {
  checkHeadersMutable(message, "append");
  validateHeaderName(name);
  const existing = message._headers.get(name.toLowerCase());
  if (!existing) return message.setHeader(name, value);
  const texts = validateHeaderTexts(name, value);
  const validated = getValidatedHeader(existing);
  existing.value = [].concat(existing.value, value);
  for (const text of texts) validated.texts.push(text);
  validatedHeaders.set(existing, validated);
  return message;
}

// Node's validateLinkHeaderValue().
const LINK_VALUE = /^(?:<[^>\r\n]*>)(?:\s*;\s*[^;"\s]+(?:=(")?[^;"\s]*\1)?)*$/;
function linkHeaderValue(link) {
  // Convert each link once, so the text joined is the text that was checked.
  let links = typeof link === "string" ? [link] : undefined;
  if (Array.isArray(link)) links = Array.from(link, (value) => `${value}`);
  if (!links?.every((value) => LINK_VALUE.test(value))) {
    const err = new TypeError("hints must be an array or string of format \"</styles.css>; rel=preload; as=style\"");
    err.code = "ERR_INVALID_ARG_VALUE";
    throw err;
  }
  return links.join(", ");
}

// An interim response goes to the socket this response owns, or waits for one. A served
// response has no socket (Lumen.serve frames it), so only its callback runs.
function writeInformation(res, status, fields, callback) {
  if (res.headersSent) {
    const err = new Error("Cannot write headers after they are sent to the client");
    err.code = "ERR_HTTP_HEADERS_SENT";
    throw err;
  }
  let head = `HTTP/1.1 ${status} ${STATUS_CODES[status]}\r\n`;
  for (const [name, value] of Object.entries(fields)) {
    validateHeaderName(name);
    // Convert once: the text checked is the text written. undefined keeps its own error.
    const text = value === undefined ? value : `${value}`;
    validateHeaderValue(name, text);
    head += `${name}: ${text}\r\n`;
  }
  head += "\r\n";
  if (res._served) {
    if (typeof callback === "function") queueMicrotask(callback);
    return;
  }
  const write = (socket) => {
    // Unlike in Node, an ended socket still reports writable here.
    if (socket.writable && !socket._writableState?.ended) socket.write(head, "latin1", callback);
  };
  if (res.socket?._httpMessage === res) write(res.socket);
  else res.once("socket", write);
}

// Node's addTrailers(). Only a response with an assigned socket sends the block.
function addTrailers(message, headers) {
  message._trailer = "";
  const isArray = Array.isArray(headers);
  for (const key of Object.keys(headers)) {
    const field = isArray ? headers[key][0] : key;
    const value = isArray ? headers[key][1] : headers[key];
    validateHeaderName(field, "Trailer name");
    let lines = [value];
    if (Array.isArray(value)) lines = value.length > 1 ? value : [value.join("; ")];
    for (const line of lines) {
      const text = `${line}`;
      if (INVALID_HEADER_CHAR.test(text)) {
        const err = new TypeError(`Invalid character in trailer content ["${field}"]`);
        err.code = "ERR_INVALID_CHAR";
        throw err;
      }
      message._trailer += `${field}: ${text}\r\n`;
    }
  }
}

// As in Node, a message without a socket applies the timeout when it gets one.
function setSocketTimeout(message, ms, callback) {
  if (callback) message.on("timeout", callback);
  if (typeof message.socket?.setTimeout === "function") message.socket.setTimeout(ms);
  else if (!message._served) message.once("socket", (socket) => socket.setTimeout(ms));
  return message;
}

function describeHttpChunk(value) {
  if (value === null) return "null";
  if (typeof value === "object") {
    const name = value.constructor?.name;
    return name ? `an instance of ${name}` : "an instance of Object";
  }
  return `type ${typeof value} (${String(value)})`;
}

const typedArrayTag = Object.getOwnPropertyDescriptor(
  Object.getPrototypeOf(Uint8Array.prototype),
  Symbol.toStringTag,
).get;

// Node's OutgoingMessage accepts only strings, Buffers, and real Uint8Arrays
// (not DataView, other TypedArrays such as Uint16Array — even with a spoofed
// Uint8Array prototype — or fake prototype objects).
function validateHttpChunk(chunk) {
  if (chunk === null) {
    throw Object.assign(new TypeError("May not write null values to stream"), {
      code: "ERR_STREAM_NULL_VALUES",
    });
  }
  if (typeof chunk !== "string" && typedArrayTag.call(chunk) !== "Uint8Array") {
    throw Object.assign(
      new TypeError(
        `The "chunk" argument must be of type string or an instance of Buffer or Uint8Array. Received ${describeHttpChunk(chunk)}`,
      ),
      { code: "ERR_INVALID_ARG_TYPE" },
    );
  }
}

function isOutgoingDead(message) {
  return !!(message.destroyed || message._writableState?.destroyed || message.aborted);
}

// Validate the chunk before checking destroyed/aborted state or fixing the head.
// A destroyed or aborted message drops valid chunks without fixing the head and
// reports ERR_STREAM_DESTROYED to the callback. Unknown encodings still fix the
// head first, matching Node's OutgoingMessage ordering.
function outgoingWrite(message, superWrite, chunk, encoding, cb) {
  if (typeof encoding === "function") {
    cb = encoding;
    encoding = null;
  }
  validateHttpChunk(chunk);
  if (isOutgoingDead(message)) {
    if (typeof cb === "function") {
      const error = message._writableState?.ended
        ? Object.assign(new Error("write after end"), { code: "ERR_STREAM_WRITE_AFTER_END" })
        : message._destroyedWriteError();
      queueMicrotask(() => cb(error));
    }
    return false;
  }
  message._implicitHeader();
  return superWrite.call(message, chunk, encoding, cb);
}

// Node's OutgoingMessage.prototype.end() treats any falsy data argument (0,
// false, "", null, undefined) as no chunk, skipping chunk and encoding checks.
function outgoingEnd(message, superEnd, chunk, encoding, cb) {
  if (typeof chunk === "function") {
    cb = chunk;
    chunk = null;
    encoding = null;
  } else if (typeof encoding === "function") {
    cb = encoding;
    encoding = null;
  }
  if (message._writableState.ended) {
    // Node reports a late chunk before it checks its type.
    if (!isOutgoingDead(message)) superEnd.call(message, chunk || null, encoding, cb);
    else if (!chunk && typeof cb === "function") message.once("finish", cb);
    return message;
  }
  if (chunk) {
    validateHttpChunk(chunk);
    if (isOutgoingDead(message)) {
      message._writableState.ended = true;
      return message;
    }
    message._implicitHeader();
    superEnd.call(message, chunk, encoding, cb);
    return message;
  }
  if (isOutgoingDead(message)) {
    message._writableState.ended = true;
    message._implicitHeader();
    return message;
  }
  message._implicitHeader();
  superEnd.call(message, null, null, cb);
  return message;
}

function ServerResponse(req) {
  Writable.call(this);
  transportWritableStates.add(this._writableState);
  this._writableState.deferWriteDispatch = true;
  this.req = req;
  this.statusCode = 200;
  this.statusMessage = undefined;
  this.headersSent = false;
  this.finished = false;
  this.sendDate = true;
  this._headers = new Map(); // lower-name -> { name, value }
  this._hasHeaderCache = false;
  this._directHeaders = null;
  this._chunks = [];
  // Status line and header fields as writeHead() sent them; later changes do not reach the wire.
  this._sentHead = null;
  this.socket = req ? req.socket : {};
  this.connection = this.socket;
  this._served = false; // set for the server's own responses
  // Synchronous end() needs no promise or extra microtask.
  this._output = null;
  this._resolveDone = null;
}
defineMethods(ServerResponse, class extends Writable {
  setHeader(name, value) {
    checkHeadersMutable(this);
    storeHeader(this._headers, name, value);
    this._hasHeaderCache = true;
    return this;
  }
  getHeader(name) {
    checkHeaderNameType(name);
    const h = this._headers.get(name.toLowerCase());
    return h ? h.value : undefined;
  }
  getHeaderNames() { return [...this._headers.values()].map((h) => h.name.toLowerCase()); }
  getRawHeaderNames() { return [...this._headers.values()].map((h) => h.name); }
  getHeaders() {
    const out = Object.create(null);
    for (const h of this._headers.values()) out[h.name.toLowerCase()] = h.value;
    return out;
  }
  hasHeader(name) { checkHeaderNameType(name); return this._headers.has(name.toLowerCase()); }
  removeHeader(name) { removeHeader(this, name); }
  setHeaders(fields) { return setHeaders(this, fields); }
  appendHeader(name, value) { return appendHeader(this, name, value); }

  // Node sends headers implicitly on the first body write / end when writeHead wasn't called.
  // Routing that through writeHead lets on-headers (morgan's response-time, compression, …) fire
  // its hook, since on-headers works by wrapping writeHead.
  _implicitHeader() {
    if (!this.headersSent) this.writeHead(this.statusCode);
  }
  writeHead(statusCode, statusMessage, headers) {
    checkHeadersMutable(this, "write");
    // Node checks the coerced integer but reports the original value on failure.
    const code = statusCode | 0;
    if (code < 100 || code > 999) {
      const err = new RangeError(__builtins.get("util").format("Invalid status code: %s", statusCode));
      err.code = "ERR_HTTP_INVALID_STATUS_CODE";
      throw err;
    }
    this.statusCode = code;
    if (typeof statusMessage === "string") this.statusMessage = statusMessage;
    else {
      if (!this.statusMessage) this.statusMessage = STATUS_CODES[code] || "unknown";
      headers = statusMessage;
    }
    // Node only exposes writeHead fields through getHeader after the
    // progressive API has created a cache (even if it is now empty).
    // The direct path still validates and emits the fields, but never
    // inserts them into that cache. Keep partial failures local as well.
    const direct = !this._hasHeaderCache && headers ? [] : null;
    const writeField = (name, value, append) => {
      if (!direct) {
        if (append) this.appendHeader(name, value);
        else this.setHeader(name, value);
        return;
      }
      validateHeaderName(name);
      // Serialize each direct value once, then validate exactly those bytes.
      // Unlike the progressive cache, this path must not retain caller-owned
      // objects or invoke a stateful conversion again when emitting headers.
      for (const text of validateHeaderTexts(name, value)) {
        direct.push([name, text]);
      }
    };
    if (headers) {
      if (Array.isArray(headers)) {
        if (Array.isArray(headers[0])) {
          const seen = new Set();
          for (const [name, value] of headers) {
            validateHeaderName(name);
            const key = name.toLowerCase();
            writeField(name, value, seen.has(key));
            seen.add(key);
          }
        } else {
          const seen = new Set();
          for (let i = 0; i < headers.length; i += 2) {
            const key = String(headers[i]).toLowerCase();
            writeField(headers[i], headers[i + 1], seen.has(key));
            seen.add(key);
          }
        }
      } else {
        for (const k of Object.keys(headers)) writeField(k, headers[k], false);
      }
    }
    // 'header' listeners (on-headers) fire here, before we mark them sent.
    this.emit("__writeHead");
    this._directHeaders = direct;
    if (this._wire || !this._served) renderHead(this);
    this.headersSent = true;
    this._sentHead = this._snapshotHead();
    return this;
  }
  // Direct writeHead() fields are not in _headers, so an empty cache can still have fields to send.
  _snapshotHead() {
    // A private pre-send hook may still have added progressive fields.
    // Preserve those additions and let them replace any conflicting direct
    // fields, just as a hook could override them before this split.
    let headers = this._directHeaders;
    if (headers === null) headers = headerPairs(this._headers);
    else if (this._headers.size) {
      headers = headers.filter(([name]) => !this._headers.has(name.toLowerCase()))
        .concat(headerPairs(this._headers));
    }
    return {
      status: this.statusCode,
      statusText: this.statusMessage,
      headers: headers.length ? headers : undefined,
    };
  }
  flushHeaders() {
    this._implicitHeader();
    if (!this._wire) this._flushRequested = true;
    else if (!this._headerSent) this._send(NO_BYTES);
  }
  writeContinue(callback) { writeInformation(this, 100, {}, callback); }
  writeProcessing(callback) { writeInformation(this, 102, {}, callback); }
  writeEarlyHints(hints, callback) {
    if (hints === null || typeof hints !== "object" || Array.isArray(hints)) {
      const err = new TypeError("The \"hints\" argument must be of type object");
      err.code = "ERR_INVALID_ARG_TYPE";
      throw err;
    }
    if (hints.link === null || hints.link === undefined) return;
    const link = linkHeaderValue(hints.link);
    if (link === "") return;
    const fields = { __proto__: null, Link: link };
    for (const key of Object.keys(hints)) if (key !== "link") fields[key] = hints[key];
    writeInformation(this, 103, fields, callback);
  }
  addTrailers(headers) { addTrailers(this, headers); }
  setTimeout(ms, callback) { return setSocketTimeout(this, ms, callback); }

  assignSocket(socket) {
    if (socket._httpMessage) {
      const err = new Error("ServerResponse has an already assigned socket");
      err.code = "ERR_HTTP_SOCKET_ASSIGNED";
      throw err;
    }
    socket._httpMessage = this;
    socket.on("close", onServerResponseClose);
    this.socket = this.connection = socket;
    if (!this._wire) { this._wire = []; queueCollected(this); } // ahead of anything a 'socket' listener writes
    this.emit("socket", socket);
    this._flushWire();
  }
  detachSocket(socket) {
    if (socket._httpMessage !== this) {
      const err = new Error("The socket is not assigned to this response");
      err.code = "ERR_INTERNAL_ASSERTION";
      throw err;
    }
    socket.removeListener("close", onServerResponseClose);
    socket._httpMessage = null;
    this.socket = this.connection = null;
  }
  _send(bytes, callback) { this._wire.push([bytes, callback]); return this._flushWire(); }
  // Without a writable socket, output waits for the next assignSocket() or write.
  _flushWire() {
    const socket = this.socket;
    if (!socket?.writable || socket.destroyed) return !(socket?.destroyed || socket?.writable === false);
    let ready = true;
    for (let [bytes, callback] of this._wire.splice(0)) {
      if (!this._headerSent) { bytes = Buffer.concat([Buffer.from(this._header, "latin1"), bytes]); this._headerSent = true; }
      // A failed write never completes the response; the socket reports the error. An empty
      // write still has to wait behind the ones the socket has not finished.
      if (bytes.length || socket.writableLength) ready = socket.write(bytes, (error) => { if (!error) callback?.(); }) !== false;
      else if (callback) queueMicrotask(callback);
    }
    return ready;
  }
  destroy(error) {
    if (!this._wire) return super.destroy(error);
    if (this.destroyed) return this;
    this.destroyed = true;
    this.writable = false;
    if (this.socket) this.socket.destroy(error); // its 'close' listener emits ours
    else queueMicrotask(() => emitResponseClose(this));
    return this;
  }

  // Validate the chunk and status while the request handler can still catch the error.
  // Writable queues _write and _final, which would throw after the handler returns.
  // With a socket, write() and end() hand their bytes to it before they return, as in Node.
  write(chunk, encoding, cb) { return outgoingWrite(this, this._writeBody, chunk, encoding, cb); }
  _writeBody(chunk, encoding, cb) {
    if (!this._wire || this._writableState.ended) return Writable.prototype.write.call(this, chunk, encoding, cb);
    if (!this._hasBody) { if (cb) queueMicrotask(cb); return true; }
    // As in Node, the socket's 'drain' is not forwarded to a hand-assigned response.
    return this._send(frameChunk(this, toBytes(chunk, encoding)), cb);
  }
  end(chunk, encoding, cb) {
    const sole = !this.headersSent && !this._writableState.ended;
    if (sole) { this._soleChunk = typeof chunk === "function" || !chunk ? "" : chunk; this._soleEncoding = this._soleChunk && typeof encoding !== "function" ? encoding : undefined; }
    try { return outgoingEnd(this, this._endBody, chunk, encoding, cb); }
    finally { if (sole) this._soleChunk = this._soleEncoding = undefined; }
  }
  _endBody(chunk, encoding, cb) {
    if (!this._writableState.ended) {
      if (this._wire) { this._sendEnd(chunk, encoding); chunk = encoding = null; }
      else if (this._trailer) this._endTrailer = this._trailer; // fixed by end(), as in Node, though the socket comes later
    }
    return Writable.prototype.end.call(this, chunk, encoding, cb);
  }
  _sendEnd(chunk, encoding) {
    let bytes = chunk == null || !this._hasBody ? NO_BYTES : frameChunk(this, toBytes(chunk, encoding));
    if (this._chunked) bytes = Buffer.concat([bytes, lastChunk(this._trailer)]);
    queueLast(this, bytes);
    this._flushWire();
  }
  _write(chunk, encoding, cb) {
    if (this._wire) return cb();
    if (chunk != null && chunk.length !== 0) {
      const borrowed = chunk instanceof Uint8Array;
      if (!this._chunks.length) this._ownsFirstChunk = !borrowed;
      this._chunks.push(borrowed ? chunk : Buffer.from(String(chunk), encoding || "utf8"));
    }
    cb();
  }
  _final(cb) {
    this.finished = true;
    if (this._wire) return this._endFlushed ? cb() : void (this._afterEndFlushed = cb);
    // Snapshot caller-owned bytes before finish listeners can mutate them.
    // A single write needs no iterator, length pass or concatenation.
    const body = this._chunks.length === 1
      ? (this._ownsFirstChunk ? this._chunks[0] : Buffer.from(this._chunks[0]))
      : Buffer.concat(this._chunks);
    // Hand the collected response to the Lumen.serve bridge.
    this._output = { ...(this._sentHead ?? this._snapshotHead()), body };
    if (this._resolveDone) this._resolveDone(this._output);
    cb();
  }
});
ServerResponse.prototype.writeHeader = ServerResponse.prototype.writeHead;

// Emit the pre-validated text list recorded when each header was set or appended.
function headerPairs(map) {
  const pairs = [];
  for (const entry of map.values()) {
    const { name, texts } = getValidatedHeader(entry);
    for (const text of texts) pairs.push([name, text]);
  }
  return pairs;
}

function Server(opts, handler) {
  if (!(this instanceof Server)) return new Server(opts, handler);
  if (typeof opts === "function") { handler = opts; opts = {}; }
  NetServer.call(this, opts);
  this.address_ = null;
  if (handler) this.on("request", handler);
  this._joinDuplicateHeaders = opts?.joinDuplicateHeaders === true;
  this._lumen = null;
  this.listening = false;
}
defineMethods(Server, class extends NetServer {
  listen(...args) {
    // Node signatures: listen(port[, host][, backlog][, cb]) / listen(options[, cb]).
    let port = 0, host = "0.0.0.0", cb;
    const first = args[0];
    if (first && typeof first === "object") {
      port = first.port ?? 0;
      host = first.host ?? "0.0.0.0";
      cb = args.find((a) => typeof a === "function");
    } else {
      port = first ?? 0;
      for (const a of args.slice(1)) {
        if (typeof a === "string") host = a;
        else if (typeof a === "function") cb = a;
      }
    }

    const scope = __builtins.get("async_hooks").AsyncLocalStorage.snapshot();
    this._lumen = Lumen.serve(
      (request, info) => this._dispatch(request, info, scope),
      {
        hostname: host === "localhost" ? "127.0.0.1" : host, port: Number(port),
        [Symbol.for("lumen.http.invalidHeader")]: takeSocket => {
          if (!this.listenerCount("clientError")) return false;
          const socket = new (__builtins.get("net").Socket)();
          const error = Object.assign(new Error("Parse Error: Invalid header token"), {
            code: "HPE_INVALID_HEADER_TOKEN", reason: "Invalid header token",
          });
          socket._adopt(__net.adoptHttp(takeSocket()));
          try { scope(() => this.emit("clientError", error, socket)); }
          catch (err) { socket.destroy(); throw err; }
          return true;
        },
      },
    );
    this.listening = true;
    if (cb) this.once("listening", cb);
    queueMicrotask(() => this.emit("listening"));
    return this;
  }

  address() {
    return this._lumen ? { address: this._lumen.hostname, family: "IPv4", port: this._lumen.port } : null;
  }

  async _dispatch(request, info, scope) {
    const socket = {
      remoteAddress: info && info.remoteAddr ? info.remoteAddr.hostname : undefined,
      remotePort: info && info.remoteAddr ? info.remoteAddr.port : undefined,
      encrypted: false,
    };
    const req = new IncomingMessage(socket);
    req.method = request.method;
    const u = new URL(request.url);
    // IncomingMessage exposes the request target, not the public URL.search getter.
    req.url = u.pathname + u._c.query;
    copyIncomingHeaders(req, request.headers, this._joinDuplicateHeaders);

    if (info.takeUpgrade && this.listenerCount("upgrade") &&
        /(?:^|,)\s*upgrade\s*(?:,|$)/i.test(req.headers.connection || "")) {
      const { connId, head } = info.takeUpgrade();
      const raw = new (__builtins.get("net").Socket)();
      raw._adopt(__net.adoptHttp(connId));
      req.socket = req.connection = raw;
      req.complete = true;
      try {
        scope(() => this.emit("upgrade", req, raw, head ? Buffer.from(head) : Buffer.alloc(0)));
      } catch (error) {
        raw.destroy();
        throw error;
      }
      return;
    }
    const res = new ServerResponse(req);
    res._served = true;
    // Registered first, so the request's own 'finish' listeners see it cleared, as in Node.
    socket._httpMessage = res;
    res.once("finish", () => { socket._httpMessage = null; });

    // Feed the (already buffered) request body into the Readable, then EOF.
    const bodyBuf = request.method === "GET" || request.method === "HEAD"
      ? null : Buffer.from(await request.arrayBuffer());
    if (this.listenerCount("request") === 0) {
      res.writeHead(404);
      res.end();
    } else {
      scope(() => {
        // The fetch bridge catches rejected handlers and turns them into
        // HTTP 500s. Node listener throws belong to the uncaught-error path.
        try {
          this.emit("request", req, res);
        } catch (error) {
          queueMicrotask(() => { throw error; });
        }
        if (bodyBuf && bodyBuf.length) req.push(bodyBuf);
        req.push(null);
        req.complete = true;
      });
    }

    const out = res._output ?? await new Promise(resolve => { res._resolveDone = resolve; });
    // writeHead() accepts a status up to 999, but the Response constructor stops at 599.
    const response = new Response(out.body.length ? out.body : null, {
      status: out.status > 599 ? 200 : out.status,
      statusText: out.statusText,
      headers: out.headers,
    });
    response.status = out.status;
    return response;
  }

  close(cb) {
    this.listening = false;
    if (cb) this.once("close", cb);
    if (!this._closing) {
      this._closing = true;
      const stopped = this._lumen ? this._lumen.shutdown() : Promise.resolve();
      stopped.then(() => {
        this._closing = false;
        this.emit("close");
      });
    }
    return this;
  }
  closeAllConnections() { if (this._lumen) this._lumen.closeAllConnections(); }
  setTimeout(_ms, cb) { if (cb) this.once("timeout", cb); return this; }
});

function createServer(opts, handler) {
  return new Server(opts, handler);
}

// Outbound client (http.request/get): buffered end-to-end over the global fetch(), mirroring the
// server side which is buffered too. ClientRequest is a Writable that collects the body until
// end(), issues one fetch(), and surfaces the reply as an IncomingMessage (Readable). Features
// fetch cannot express (trailers, Expect: 100-continue) throw
// honestly; http.Agent is accepted as connection-pool metadata but drives no real pool.
function notSupportedOverFetch(what) {
  throw new Error(`node:http ${what} is not supported in lumen (the client runs over fetch(), which cannot express it)`);
}

// Normalize the (url | options), (options), optional-callback overloads into one options object.
// Node accepts request(url[,options][,cb]) and request(options[,cb]); url may be a string or URL.
function normalizeClientArgs(input, options, cb, defaultProtocol) {
  let opts = {};
  if (typeof input === "string" || input instanceof URL) {
    const u = input instanceof URL ? input : new URL(input);
    opts.protocol = u.protocol;
    opts.hostname = decodeURIComponent(u.hostname);
    if (u.port) opts.port = u.port;
    opts.path = (u.pathname || "/") + (u.search || "");
    if (u.username || u.password) opts.auth = `${decodeURIComponent(u.username)}:${decodeURIComponent(u.password)}`;
    if (options && typeof options === "object") Object.assign(opts, options);
    else if (typeof options === "function") cb = options;
  } else if (input && typeof input === "object") {
    opts = { ...input };
    if (typeof options === "function") cb = options;
    else if (options && typeof options === "object") Object.assign(opts, options);
  } else if (typeof input === "function") {
    cb = input;
  }
  if (!opts.protocol) opts.protocol = defaultProtocol || "http:";
  opts._cb = typeof cb === "function" ? cb : undefined;
  return opts;
}

// Headers fetch computes/forbids itself; drop them so the fetch layer sets them correctly.
const CLIENT_SKIP_HEADERS = new Set(["host", "connection", "content-length", "transfer-encoding", "keep-alive", "upgrade"]);

// ---- header validators (real; Node-shaped error codes) ----------------------------------------
// RFC 7230 token chars; matches Node's checkIsHttpToken.
const HTTP_TOKEN = /^[\^_`a-zA-Z\-0-9!#$%&'*+.|~]+$/;
// A control char (other than tab) anywhere in a header value is invalid.
const INVALID_HEADER_CHAR = /[^\t\x20-\x7e\x80-\xff]/;
function validateHeaderName(name, label) {
  if (typeof name !== "string" || name === "" || !HTTP_TOKEN.test(name)) {
    const err = new TypeError(`${label || "Header name"} must be a valid HTTP token ["${name}"]`);
    err.code = "ERR_INVALID_HTTP_TOKEN";
    throw err;
  }
}
function validateHeaderText(name, value) {
  if (value === undefined) {
    const err = new TypeError(`Invalid value "${value}" for header "${name}"`);
    err.code = "ERR_HTTP_INVALID_HEADER_VALUE";
    throw err;
  }
  const text = `${value}`;
  if (INVALID_HEADER_CHAR.test(text)) {
    const err = new TypeError(`Invalid character in header content ["${name}"]`);
    err.code = "ERR_INVALID_CHAR";
    throw err;
  }
  return text;
}
function validateHeaderTexts(name, value) {
  if (Array.isArray(value)) {
    const texts = [];
    for (let i = 0; i < value.length; i++) {
      texts.push(validateHeaderText(name, value[i]));
    }
    return texts;
  }
  return [validateHeaderText(name, value)];
}
function validateHeaderValue(name, value) {
  validateHeaderTexts(name, value);
}

// ---- OutgoingMessage / ClientRequest ----------------------------------------------------------
// Node's ServerResponse extends OutgoingMessage (the header-management Writable base). ServerResponse
// above is self-contained (to avoid perturbing the working server path), so OutgoingMessage is a
// standalone base exported for the class surface / instanceof checks. ClientRequest drives an
// outbound request, which needs a socket lumen doesn't expose — constructing it throws honestly.
function OutgoingMessage() {
  Writable.call(this);
  this.headersSent = false;
  this.finished = false;
  this.sendDate = true;
  this._headers = new Map();
}
defineMethods(OutgoingMessage, class extends Writable {
  setHeaders(fields) { return setHeaders(this, fields); }
  appendHeader(name, value) { return appendHeader(this, name, value); }

  setHeader(name, value) {
    checkHeadersMutable(this);
    storeHeader(this._headers, name, value);
    return this;
  }
  getHeader(name) { checkHeaderNameType(name); const h = this._headers.get(name.toLowerCase()); return h ? h.value : undefined; }
  getHeaderNames() { return [...this._headers.values()].map((h) => h.name.toLowerCase()); }
  getRawHeaderNames() { return [...this._headers.values()].map((h) => h.name); }
  getHeaders() { const out = Object.create(null); for (const h of this._headers.values()) out[h.name.toLowerCase()] = h.value; return out; }
  hasHeader(name) { checkHeaderNameType(name); return this._headers.has(name.toLowerCase()); }
  removeHeader(name) { removeHeader(this, name); }
  addTrailers(headers) { addTrailers(this, headers); }
  setTimeout(ms, callback) { return setSocketTimeout(this, ms, callback); }
});

// The connection destination is selected at request construction. Public
// host/port/protocol remain writable metadata, not a way to redirect it.
const requestDestinations = new WeakMap();
function ClientRequest(input, options, cb) {
  OutgoingMessage.call(this);
  transportWritableStates.add(this._writableState);
  this._writableState.deferWriteDispatch = true;
  const opts = normalizeClientArgs(input, options, cb, (new.target && new.target._defaultProtocol) || "http:");
  // fetch cannot delegate connection setup to an Agent. Never bypass
  // a caller's routing policy by silently falling back to a direct socket.
  const agent = opts.agent;
  if (agent != null && agent !== false &&
      (!plainAgents.has(agent) || agent.createConnection !== defaultCreateConnection ||
       agent.addRequest !== undefined || agent.connect !== undefined || agent.options?.createConnection)) {
    const error = new TypeError("Custom HTTP agents are not supported by this transport");
    error.code = "ERR_HTTP_AGENT_UNSUPPORTED";
    throw error;
  }
  this.protocol = opts.protocol;
  this.method = String(opts.method || "GET").toUpperCase();
  this.path = opts.path || "/";
  this.host = opts.hostname || opts.host || "localhost";
  const defaultPort = this.protocol === "https:" ? 443 : 80;
  this.port = opts.port != null ? Number(opts.port) : defaultPort;
  requestDestinations.set(this, { host: this.host, port: this.port, protocol: this.protocol });
  this._opts = opts;
  this._bodyChunks = [];
  this.aborted = false;
  this.reusedSocket = false;
  this._controller = new AbortController();
  this._timeoutMs = typeof opts.timeout === "number" ? opts.timeout : undefined;
  this._timer = null;
  this.res = null;
  // Minimal socket surface (Node code inspects a few fields); connecting/timeout are cosmetic.
  this.socket = { remoteAddress: this.host, remotePort: this.port, encrypted: this.protocol === "https:", destroyed: false };
  this.connection = this.socket;

  if (opts.headers) {
    for (const k of Object.keys(opts.headers)) {
      if (opts.headers[k] !== undefined) this.setHeader(k, opts.headers[k]);
    }
  }
  if (opts.auth && !this.hasHeader("authorization")) {
    this.setHeader("Authorization", "Basic " + Buffer.from(String(opts.auth)).toString("base64"));
  }
  if (opts._cb) this.once("response", opts._cb);

  // An AbortSignal in the options aborts the in-flight request (WHATWG semantics).
  const sig = opts.signal;
  if (sig && typeof sig.addEventListener === "function") {
    if (sig.aborted) queueMicrotask(() => this.destroy(sig.reason));
    else sig.addEventListener("abort", () => this.destroy(sig.reason), { once: true });
  }
  // Node's socket inactivity timeout: fire 'timeout' if the reply hasn't arrived. It does NOT
  // abort the request — the listener decides (Node behaviour).
  if (this._timeoutMs !== undefined) this.setTimeout(this._timeoutMs);
}
defineMethods(ClientRequest, class extends OutgoingMessage {
  setTimeout(ms, cb) {
    this._timeoutMs = ms;
    if (cb) this.once("timeout", cb);
    if (this._timer) { clearTimeout(this._timer); this._timer = null; }
    if (ms > 0) {
      this._timer = setTimeout(() => { this._timer = null; this.emit("timeout"); }, ms);
      if (this._timer && typeof this._timer.unref === "function") this._timer.unref();
    }
    return this;
  }
  _clearTimer() { if (this._timer) { clearTimeout(this._timer); this._timer = null; } }

  _write(chunk, encoding, cb) {
    if (chunk != null && chunk.length !== 0) {
      this._bodyChunks.push(chunk instanceof Uint8Array ? chunk : Buffer.from(String(chunk), encoding || "utf8"));
    }
    cb();
  }
  _final(cb) { this._send(); cb(); }

  // The first write(), flushHeaders() or end() fixes the request line and header fields, the
  // latter as strings: changing a value array afterwards does not reach the wire. The connection
  // destination is fixed earlier, at construction (requestDestinations). Both transports send
  // this copy, and they run later.
  _implicitHeader() {
    if (this.headersSent) return;
    this.headersSent = true;
    const { method, path } = this;
    this._sentHead = { method, path, headers: headerPairs(this._headers) };
  }
  // Writable throws on a rejected call. Node rejects a bad chunk before it fixes the head, but
  // reports an unknown encoding afterwards, so only that error still fixes it. A destroyed or
  // aborted request drops a chunk before fixing the head. end() writes its chunk through here.
  // _write and _final are deferred, so neither runs before the head is fixed.
  write(chunk, encoding, cb) {
    return outgoingWrite(this, super.write, chunk, encoding, cb);
  }
  end(chunk, encoding, cb) {
    return outgoingEnd(this, super.end, chunk, encoding, cb);
  }

  // fetch consumes the transport. An Upgrade request instead hands the open
  // socket and any bytes following the 101 headers directly to the caller.
  _sendUpgrade(address) {
    const { host, port } = requestDestinations.get(this);
    if (this._bodyChunks.length) throw new Error("Upgrade requests with a body are unsupported");
    const { method, path, headers } = this._sentHead;
    if (!HTTP_TOKEN.test(method) || /[^\x21-\x7e]/.test(path))
      throw new TypeError("Invalid HTTP request line");
    // headersSent is already true, and nothing is on the wire yet.
    if (!this.hasHeader("host")) {
      const value = host + ":" + port;
      storeHeader(this._headers, "Host", value);
      headers.push(["Host", value]);
    }
    let request = method + " " + path + " HTTP/1.1\r\n";
    for (const [name, value] of headers) {
      request += name + ": " + value + "\r\n";
    }
    const socket = this._opts.createConnection
      ? this._opts.createConnection({ ...this._opts, host: address, port })
      : __builtins.get("net").connect(port, address);
    this.socket = this.connection = this._upgradeSocket = socket;
    let receive;
    const detach = () => {
      if (receive) socket.removeListener("data", receive);
      socket.removeListener("end", ended);
      socket.removeListener("error", fail);
    };
    const fail = error => { detach(); this.destroy(error); };
    const ended = () => fail(new Error("Socket closed before upgrade"));
    socket.once("error", fail);
    socket.once("end", ended);
    let bytes = Buffer.alloc(0);
    receive = chunk => {
      bytes = Buffer.concat([bytes, chunk]);
      const header = bytes.subarray(0, 16388).toString("latin1");
      const end = header.indexOf("\r\n\r\n");
      if (end > 16384 || (end < 0 && bytes.length > 16384))
        return fail(new Error("HTTP upgrade headers too large"));
      if (end < 0) return;
      const lines = header.slice(0, end).split("\r\n");
      const status = /^HTTP\/1\.[01] (\d{3})\b(.*)$/.exec(lines.shift());
      if (!status) return fail(new Error("Invalid HTTP response"));
      const res = new IncomingMessage(socket);
      res.statusCode = Number(status[1]);
      res.statusMessage = status[2].trim();
      let hasContentLength = false;
      for (const line of lines) {
        const colon = line.indexOf(":");
        if (colon < 1) return fail(new Error("Invalid HTTP header"));
        const name = line.slice(0, colon), value = line.slice(colon + 1).trim();
        const lower = name.toLowerCase();
        if (lower === "content-length") {
          if (hasContentLength) {
            return fail(Object.assign(new Error("Parse Error: Duplicate Content-Length"), {
              code: "HPE_UNEXPECTED_CONTENT_LENGTH",
              reason: "Duplicate Content-Length",
            }));
          }
          hasContentLength = true;
        }
        res.rawHeaders.push(name, value);
        addUpgradeHeader(res.headers, lower, value, this._opts.joinDuplicateHeaders);
      }
      this._clearTimer();
      detach();
      this._upgradeSocket = null;
      const head = bytes.subarray(end + 4);
      if (res.statusCode === 101) {
        if (!this.emit("upgrade", res, socket, head)) socket.destroy();
      } else {
        socket.on("error", error => res.destroy(error));
        this.emit("response", res);
        if (head.length) res.push(head);
        socket.on("data", chunk => res.push(chunk));
        socket.on("end", () => res.push(null));
      }
    };
    socket.on("data", receive);
    socket.once("connect", () => socket.write(request + "\r\n"));
  }

  async _resolveAddress() {
    const { lookup, blockList, family, hints } = this._opts;
    const net = __builtins.get("net");
    let address = requestDestinations.get(this).host.replace(/^\[|\]$/g, "");
    if (!net.isIP(address)) {
      const resolve = lookup || __builtins.get("dns").lookup;
      address = await new Promise((done, fail) => {
        resolve(address, { family: family || 0, hints: hints || 0, all: false },
          (error, ip) => error ? fail(error) : done(ip));
      });
    }
    const version = net.isIP(address);
    if (!version) throw Object.assign(new TypeError("Invalid IP address"), { code: "ERR_INVALID_IP_ADDRESS" });
    if (blockList && blockList.check(address, version === 6 ? "ipv6" : "ipv4")) {
      throw Object.assign(new Error("IP address is blocked: " + address), { code: "ERR_IP_BLOCKED" });
    }
    return address;
  }

  async _send() {
    if (this.aborted || this.destroyed) return;
    this._implicitHeader();
    const { host, port, protocol } = requestDestinations.get(this);
    const { method, path, headers: fields } = this._sentHead;
    let address;
    if (this._opts.lookup || this._opts.blockList) {
      try { address = await this._resolveAddress(); }
      catch (error) { if (!this.aborted && !this.destroyed) this.destroy(error); return; }
      if (this.aborted || this.destroyed) return;
      this.socket.remoteAddress = address;
    }
    if (this.hasHeader("upgrade") && protocol === "http:") {
      try { this._sendUpgrade(address || host); } catch (error) { this.destroy(error); }
      return;
    }
    const url = `${protocol}//${host}${port ? ":" + port : ""}${path}`;
    const headers = new Headers();
    for (const [name, value] of fields) {
      if (!CLIENT_SKIP_HEADERS.has(name.toLowerCase())) headers.append(name, value);
    }
    const noBody = method === "GET" || method === "HEAD";
    let total = 0;
    for (const c of this._bodyChunks) total += c.length;
    const body = noBody || total === 0 ? undefined : Buffer.concat(this._bodyChunks, total);

    let fetchRes;
    try {
      fetchRes = await fetch(url, {
        method,
        headers,
        body,
        signal: this._controller.signal,
        redirect: "manual",
        [Symbol.for("lumen.http.separateCookies")]: true,
        [Symbol.for("lumen.http.connectAddress")]: address,
      });
    } catch (err) {
      this._clearTimer();
      if (this.aborted) return; // 'abort'/'error' already surfaced by destroy()
      this.emit("error", err);
      return;
    }
    if (this.aborted || this.destroyed) return;

    const res = new IncomingMessage(this.socket);
    res.statusCode = fetchRes.status;
    res.statusMessage = fetchRes.statusText || STATUS_CODES[fetchRes.status] || "";
    res.url = url;
    res.method = method;
    copyIncomingHeaders(res, fetchRes.headers, this._opts.joinDuplicateHeaders);

    this.res = res;
    res.req = this;
    this.emit("response", res);

    // Buffered body: read it all, push into the Readable, then EOF.
    let buf;
    try { buf = Buffer.from(await fetchRes.arrayBuffer()); } catch { buf = Buffer.alloc(0); }
    this._clearTimer();
    if (this.aborted || this.destroyed) { res.push(null); return; }
    if (buf.length) res.push(buf);
    res.push(null);
    res.complete = true;
  }

  abort() {
    if (this.aborted) return;
    this.aborted = true;
    this._clearTimer();
    try { this._controller.abort(); } catch {}
    if (this._upgradeSocket) this._upgradeSocket.destroy();
    this.socket.destroyed = true;
    this.emit("abort");
    process.nextTick(() => this.destroy());
  }
  destroy(err) {
    if (this.destroyed) return this;
    this.destroyed = true;
    if (this._upgradeSocket) this._upgradeSocket.destroy();
    this._clearTimer();
    try { this._controller.abort(); } catch {}
    this.socket.destroyed = true;
    if (err) this.emit("error", err);
    this.emit("close");
    return this;
  }

  // Fetch cannot expose the raw socket, so these Node affordances throw honestly.
  flushHeaders() { this._implicitHeader(); }
});
ClientRequest._defaultProtocol = "http:";

// http.request(url|options[,options][,cb]) — build a ClientRequest. Not auto-ended (the caller
// writes a body then calls end()); http.get ends immediately.
function request(input, options, cb) {
  return new ClientRequest(input, options, cb);
}
function get(input, options, cb) {
  const req = new ClientRequest(input, options, cb);
  req.end();
  return req;
}
function httpsRequest(input, options, cb) {
  const req = new HttpsClientRequest(input, options, cb);
  return req;
}
function httpsGet(input, options, cb) {
  const req = new HttpsClientRequest(input, options, cb);
  req.end();
  return req;
}
// https twin: same client, default protocol https:. fetch uses lumen's verified TLS backend.
class HttpsClientRequest extends ClientRequest {}
HttpsClientRequest._defaultProtocol = "https:";

// The internal connection listener wires a raw socket into the request pipeline — not available
// without JS sockets. Exported (Node exposes it) but honest.
function _connectionListener() {
  throw new Error("node:http _connectionListener is not supported in lumen (raw sockets are not exposed to JS)");
}

// setMaxIdleHTTPParsers tunes the parser free-list; lumen keeps no such pool, so this is a no-op
// that still validates like Node (accepts a number).
function setMaxIdleHTTPParsers(_max) { /* no-op: lumen keeps no HTTP parser free-list */ }

// Client-side Agent: accepted as connection-pool metadata but drives no real pool — the client
// runs over fetch(), which manages its own connections. Documented as a no-op (Node users pass an
// Agent for keep-alive/socket tuning; none of that is observable through fetch, so it's ignored).
const plainAgents = new WeakSet();
function Agent(options) {
  if (!(this instanceof Agent)) return new Agent(options);
  if (options === undefined) options = {};
  EventEmitter.init.call(this);
  this.options = { ...options };
  if (new.target === Agent) plainAgents.add(this);
  this.maxSockets = options.maxSockets ?? Infinity;
  this.maxFreeSockets = options.maxFreeSockets ?? 256;
  this.keepAlive = options.keepAlive ?? false;
  this.sockets = {};
  this.freeSockets = {};
  this.requests = {};
  this.protocol = "http:";
}
defineMethods(Agent, class extends EventEmitter {
  // No real socket pool exists (fetch owns connections); raw socket creation isn't available.
  createConnection() { notSupportedOverFetch("Agent.createConnection (raw sockets)"); }
  getName() { return "localhost:"; }
  destroy() {}
});
const defaultCreateConnection = Agent.prototype.createConnection;
const globalAgent = new Agent();

// WebSocket family: re-export the web globals so `http.WebSocket` etc. resolve (Node re-exports the
// same globals). Missing ones fall back to a named stub class so the key still exists.
const WebSocket = globalThis.WebSocket || class WebSocket {};
const MessageEvent = globalThis.MessageEvent || class MessageEvent {};
const CloseEvent = globalThis.CloseEvent || class CloseEvent {};

const http = {
  createServer,
  Server,
  IncomingMessage,
  ServerResponse,
  OutgoingMessage,
  ClientRequest,
  STATUS_CODES,
  METHODS,
  request,
  get,
  Agent,
  globalAgent,
  maxHeaderSize: 16384,
  validateHeaderName,
  validateHeaderValue,
  setMaxIdleHTTPParsers,
  _connectionListener,
  WebSocket,
  MessageEvent,
  CloseEvent,
};

__builtins.set("http", http);

// The client supports TLS, but Lumen.serve has no TLS listener. Never
// substitute a plaintext server for either HTTPS construction path.
const HttpsServer = function Server() {
  const error = new Error("HTTPS servers are unavailable because Lumen lacks server-side TLS");
  error.code = "ERR_HTTPS_SERVER_UNSUPPORTED";
  throw error;
};

__builtins.set("https", {
  Server: HttpsServer,
  createServer() { return new HttpsServer(); },
  request: httpsRequest,
  get: httpsGet,
  ClientRequest: HttpsClientRequest,
  Agent,
  globalAgent: new Agent(),
});
