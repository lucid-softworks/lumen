// node:http2 core constants, settings codecs, and session API.

const stream = __builtins.get("stream");
const { Duplex, Readable, Writable } = stream;
const EventEmitter = __builtins.get("events");
const codec = globalThis.__lumenHttp2Codec;

// Full HTTP/2 constants table, copied verbatim from Node v22 (pure data — nghttp2 error codes,
// frame flags, settings ids, default settings, canonical header/method/status name maps).
const constants = {
  "NGHTTP2_ERR_FRAME_SIZE_ERROR": -522, "NGHTTP2_SESSION_SERVER": 0, "NGHTTP2_SESSION_CLIENT": 1, "NGHTTP2_STREAM_STATE_IDLE": 1, "NGHTTP2_STREAM_STATE_OPEN": 2, "NGHTTP2_STREAM_STATE_RESERVED_LOCAL": 3, "NGHTTP2_STREAM_STATE_RESERVED_REMOTE": 4, "NGHTTP2_STREAM_STATE_HALF_CLOSED_LOCAL": 5, "NGHTTP2_STREAM_STATE_HALF_CLOSED_REMOTE": 6, "NGHTTP2_STREAM_STATE_CLOSED": 7, "NGHTTP2_FLAG_NONE": 0, "NGHTTP2_FLAG_END_STREAM": 1, "NGHTTP2_FLAG_END_HEADERS": 4, "NGHTTP2_FLAG_ACK": 1, "NGHTTP2_FLAG_PADDED": 8, "NGHTTP2_FLAG_PRIORITY": 32, "DEFAULT_SETTINGS_HEADER_TABLE_SIZE": 4096, "DEFAULT_SETTINGS_ENABLE_PUSH": 1, "DEFAULT_SETTINGS_MAX_CONCURRENT_STREAMS": 4294967295, "DEFAULT_SETTINGS_INITIAL_WINDOW_SIZE": 65535, "DEFAULT_SETTINGS_MAX_FRAME_SIZE": 16384, "DEFAULT_SETTINGS_MAX_HEADER_LIST_SIZE": 65535, "DEFAULT_SETTINGS_ENABLE_CONNECT_PROTOCOL": 0, "MAX_MAX_FRAME_SIZE": 16777215, "MIN_MAX_FRAME_SIZE": 16384, "MAX_INITIAL_WINDOW_SIZE": 2147483647, "NGHTTP2_SETTINGS_HEADER_TABLE_SIZE": 1, "NGHTTP2_SETTINGS_ENABLE_PUSH": 2, "NGHTTP2_SETTINGS_MAX_CONCURRENT_STREAMS": 3, "NGHTTP2_SETTINGS_INITIAL_WINDOW_SIZE": 4, "NGHTTP2_SETTINGS_MAX_FRAME_SIZE": 5, "NGHTTP2_SETTINGS_MAX_HEADER_LIST_SIZE": 6, "NGHTTP2_SETTINGS_ENABLE_CONNECT_PROTOCOL": 8, "PADDING_STRATEGY_NONE": 0, "PADDING_STRATEGY_ALIGNED": 1, "PADDING_STRATEGY_MAX": 2, "PADDING_STRATEGY_CALLBACK": 1, "NGHTTP2_NO_ERROR": 0, "NGHTTP2_PROTOCOL_ERROR": 1, "NGHTTP2_INTERNAL_ERROR": 2, "NGHTTP2_FLOW_CONTROL_ERROR": 3, "NGHTTP2_SETTINGS_TIMEOUT": 4, "NGHTTP2_STREAM_CLOSED": 5, "NGHTTP2_FRAME_SIZE_ERROR": 6, "NGHTTP2_REFUSED_STREAM": 7, "NGHTTP2_CANCEL": 8, "NGHTTP2_COMPRESSION_ERROR": 9, "NGHTTP2_CONNECT_ERROR": 10, "NGHTTP2_ENHANCE_YOUR_CALM": 11, "NGHTTP2_INADEQUATE_SECURITY": 12, "NGHTTP2_HTTP_1_1_REQUIRED": 13, "NGHTTP2_DEFAULT_WEIGHT": 16,
  "HTTP2_HEADER_STATUS": ":status", "HTTP2_HEADER_METHOD": ":method", "HTTP2_HEADER_AUTHORITY": ":authority", "HTTP2_HEADER_SCHEME": ":scheme", "HTTP2_HEADER_PATH": ":path", "HTTP2_HEADER_PROTOCOL": ":protocol", "HTTP2_HEADER_ACCEPT_ENCODING": "accept-encoding", "HTTP2_HEADER_ACCEPT_LANGUAGE": "accept-language", "HTTP2_HEADER_ACCEPT_RANGES": "accept-ranges", "HTTP2_HEADER_ACCEPT": "accept", "HTTP2_HEADER_ACCESS_CONTROL_ALLOW_CREDENTIALS": "access-control-allow-credentials", "HTTP2_HEADER_ACCESS_CONTROL_ALLOW_HEADERS": "access-control-allow-headers", "HTTP2_HEADER_ACCESS_CONTROL_ALLOW_METHODS": "access-control-allow-methods", "HTTP2_HEADER_ACCESS_CONTROL_ALLOW_ORIGIN": "access-control-allow-origin", "HTTP2_HEADER_ACCESS_CONTROL_EXPOSE_HEADERS": "access-control-expose-headers", "HTTP2_HEADER_ACCESS_CONTROL_REQUEST_HEADERS": "access-control-request-headers", "HTTP2_HEADER_ACCESS_CONTROL_REQUEST_METHOD": "access-control-request-method", "HTTP2_HEADER_AGE": "age", "HTTP2_HEADER_AUTHORIZATION": "authorization", "HTTP2_HEADER_CACHE_CONTROL": "cache-control", "HTTP2_HEADER_CONNECTION": "connection", "HTTP2_HEADER_CONTENT_DISPOSITION": "content-disposition", "HTTP2_HEADER_CONTENT_ENCODING": "content-encoding", "HTTP2_HEADER_CONTENT_LENGTH": "content-length", "HTTP2_HEADER_CONTENT_TYPE": "content-type", "HTTP2_HEADER_COOKIE": "cookie", "HTTP2_HEADER_DATE": "date", "HTTP2_HEADER_ETAG": "etag", "HTTP2_HEADER_FORWARDED": "forwarded", "HTTP2_HEADER_HOST": "host", "HTTP2_HEADER_IF_MODIFIED_SINCE": "if-modified-since", "HTTP2_HEADER_IF_NONE_MATCH": "if-none-match", "HTTP2_HEADER_IF_RANGE": "if-range", "HTTP2_HEADER_LAST_MODIFIED": "last-modified", "HTTP2_HEADER_LINK": "link", "HTTP2_HEADER_LOCATION": "location", "HTTP2_HEADER_RANGE": "range", "HTTP2_HEADER_REFERER": "referer", "HTTP2_HEADER_SERVER": "server", "HTTP2_HEADER_SET_COOKIE": "set-cookie", "HTTP2_HEADER_STRICT_TRANSPORT_SECURITY": "strict-transport-security", "HTTP2_HEADER_TRANSFER_ENCODING": "transfer-encoding", "HTTP2_HEADER_TE": "te", "HTTP2_HEADER_UPGRADE_INSECURE_REQUESTS": "upgrade-insecure-requests", "HTTP2_HEADER_UPGRADE": "upgrade", "HTTP2_HEADER_USER_AGENT": "user-agent", "HTTP2_HEADER_VARY": "vary", "HTTP2_HEADER_X_CONTENT_TYPE_OPTIONS": "x-content-type-options", "HTTP2_HEADER_X_FRAME_OPTIONS": "x-frame-options", "HTTP2_HEADER_KEEP_ALIVE": "keep-alive", "HTTP2_HEADER_PROXY_CONNECTION": "proxy-connection", "HTTP2_HEADER_X_XSS_PROTECTION": "x-xss-protection", "HTTP2_HEADER_ALT_SVC": "alt-svc", "HTTP2_HEADER_CONTENT_SECURITY_POLICY": "content-security-policy", "HTTP2_HEADER_EARLY_DATA": "early-data", "HTTP2_HEADER_EXPECT_CT": "expect-ct", "HTTP2_HEADER_ORIGIN": "origin", "HTTP2_HEADER_PURPOSE": "purpose", "HTTP2_HEADER_TIMING_ALLOW_ORIGIN": "timing-allow-origin", "HTTP2_HEADER_X_FORWARDED_FOR": "x-forwarded-for", "HTTP2_HEADER_PRIORITY": "priority", "HTTP2_HEADER_ACCEPT_CHARSET": "accept-charset", "HTTP2_HEADER_ACCESS_CONTROL_MAX_AGE": "access-control-max-age", "HTTP2_HEADER_ALLOW": "allow", "HTTP2_HEADER_CONTENT_LANGUAGE": "content-language", "HTTP2_HEADER_CONTENT_LOCATION": "content-location", "HTTP2_HEADER_CONTENT_MD5": "content-md5", "HTTP2_HEADER_CONTENT_RANGE": "content-range", "HTTP2_HEADER_DNT": "dnt", "HTTP2_HEADER_EXPECT": "expect", "HTTP2_HEADER_EXPIRES": "expires", "HTTP2_HEADER_FROM": "from", "HTTP2_HEADER_IF_MATCH": "if-match", "HTTP2_HEADER_IF_UNMODIFIED_SINCE": "if-unmodified-since", "HTTP2_HEADER_MAX_FORWARDS": "max-forwards", "HTTP2_HEADER_PREFER": "prefer", "HTTP2_HEADER_PROXY_AUTHENTICATE": "proxy-authenticate", "HTTP2_HEADER_PROXY_AUTHORIZATION": "proxy-authorization", "HTTP2_HEADER_REFRESH": "refresh", "HTTP2_HEADER_RETRY_AFTER": "retry-after", "HTTP2_HEADER_TRAILER": "trailer", "HTTP2_HEADER_TK": "tk", "HTTP2_HEADER_VIA": "via", "HTTP2_HEADER_WARNING": "warning", "HTTP2_HEADER_WWW_AUTHENTICATE": "www-authenticate", "HTTP2_HEADER_HTTP2_SETTINGS": "http2-settings",
  "HTTP2_METHOD_ACL": "ACL", "HTTP2_METHOD_BASELINE_CONTROL": "BASELINE-CONTROL", "HTTP2_METHOD_BIND": "BIND", "HTTP2_METHOD_CHECKIN": "CHECKIN", "HTTP2_METHOD_CHECKOUT": "CHECKOUT", "HTTP2_METHOD_CONNECT": "CONNECT", "HTTP2_METHOD_COPY": "COPY", "HTTP2_METHOD_DELETE": "DELETE", "HTTP2_METHOD_GET": "GET", "HTTP2_METHOD_HEAD": "HEAD", "HTTP2_METHOD_LABEL": "LABEL", "HTTP2_METHOD_LINK": "LINK", "HTTP2_METHOD_LOCK": "LOCK", "HTTP2_METHOD_MERGE": "MERGE", "HTTP2_METHOD_MKACTIVITY": "MKACTIVITY", "HTTP2_METHOD_MKCALENDAR": "MKCALENDAR", "HTTP2_METHOD_MKCOL": "MKCOL", "HTTP2_METHOD_MKREDIRECTREF": "MKREDIRECTREF", "HTTP2_METHOD_MKWORKSPACE": "MKWORKSPACE", "HTTP2_METHOD_MOVE": "MOVE", "HTTP2_METHOD_OPTIONS": "OPTIONS", "HTTP2_METHOD_ORDERPATCH": "ORDERPATCH", "HTTP2_METHOD_PATCH": "PATCH", "HTTP2_METHOD_POST": "POST", "HTTP2_METHOD_PRI": "PRI", "HTTP2_METHOD_PROPFIND": "PROPFIND", "HTTP2_METHOD_PROPPATCH": "PROPPATCH", "HTTP2_METHOD_PUT": "PUT", "HTTP2_METHOD_REBIND": "REBIND", "HTTP2_METHOD_REPORT": "REPORT", "HTTP2_METHOD_SEARCH": "SEARCH", "HTTP2_METHOD_TRACE": "TRACE", "HTTP2_METHOD_UNBIND": "UNBIND", "HTTP2_METHOD_UNCHECKOUT": "UNCHECKOUT", "HTTP2_METHOD_UNLINK": "UNLINK", "HTTP2_METHOD_UNLOCK": "UNLOCK", "HTTP2_METHOD_UPDATE": "UPDATE", "HTTP2_METHOD_UPDATEREDIRECTREF": "UPDATEREDIRECTREF", "HTTP2_METHOD_VERSION_CONTROL": "VERSION-CONTROL",
  "HTTP_STATUS_CONTINUE": 100, "HTTP_STATUS_SWITCHING_PROTOCOLS": 101, "HTTP_STATUS_PROCESSING": 102, "HTTP_STATUS_EARLY_HINTS": 103, "HTTP_STATUS_OK": 200, "HTTP_STATUS_CREATED": 201, "HTTP_STATUS_ACCEPTED": 202, "HTTP_STATUS_NON_AUTHORITATIVE_INFORMATION": 203, "HTTP_STATUS_NO_CONTENT": 204, "HTTP_STATUS_RESET_CONTENT": 205, "HTTP_STATUS_PARTIAL_CONTENT": 206, "HTTP_STATUS_MULTI_STATUS": 207, "HTTP_STATUS_ALREADY_REPORTED": 208, "HTTP_STATUS_IM_USED": 226, "HTTP_STATUS_MULTIPLE_CHOICES": 300, "HTTP_STATUS_MOVED_PERMANENTLY": 301, "HTTP_STATUS_FOUND": 302, "HTTP_STATUS_SEE_OTHER": 303, "HTTP_STATUS_NOT_MODIFIED": 304, "HTTP_STATUS_USE_PROXY": 305, "HTTP_STATUS_TEMPORARY_REDIRECT": 307, "HTTP_STATUS_PERMANENT_REDIRECT": 308, "HTTP_STATUS_BAD_REQUEST": 400, "HTTP_STATUS_UNAUTHORIZED": 401, "HTTP_STATUS_PAYMENT_REQUIRED": 402, "HTTP_STATUS_FORBIDDEN": 403, "HTTP_STATUS_NOT_FOUND": 404, "HTTP_STATUS_METHOD_NOT_ALLOWED": 405, "HTTP_STATUS_NOT_ACCEPTABLE": 406, "HTTP_STATUS_PROXY_AUTHENTICATION_REQUIRED": 407, "HTTP_STATUS_REQUEST_TIMEOUT": 408, "HTTP_STATUS_CONFLICT": 409, "HTTP_STATUS_GONE": 410, "HTTP_STATUS_LENGTH_REQUIRED": 411, "HTTP_STATUS_PRECONDITION_FAILED": 412, "HTTP_STATUS_PAYLOAD_TOO_LARGE": 413, "HTTP_STATUS_URI_TOO_LONG": 414, "HTTP_STATUS_UNSUPPORTED_MEDIA_TYPE": 415, "HTTP_STATUS_RANGE_NOT_SATISFIABLE": 416, "HTTP_STATUS_EXPECTATION_FAILED": 417, "HTTP_STATUS_TEAPOT": 418, "HTTP_STATUS_MISDIRECTED_REQUEST": 421, "HTTP_STATUS_UNPROCESSABLE_ENTITY": 422, "HTTP_STATUS_LOCKED": 423, "HTTP_STATUS_FAILED_DEPENDENCY": 424, "HTTP_STATUS_TOO_EARLY": 425, "HTTP_STATUS_UPGRADE_REQUIRED": 426, "HTTP_STATUS_PRECONDITION_REQUIRED": 428, "HTTP_STATUS_TOO_MANY_REQUESTS": 429, "HTTP_STATUS_REQUEST_HEADER_FIELDS_TOO_LARGE": 431, "HTTP_STATUS_UNAVAILABLE_FOR_LEGAL_REASONS": 451, "HTTP_STATUS_INTERNAL_SERVER_ERROR": 500, "HTTP_STATUS_NOT_IMPLEMENTED": 501, "HTTP_STATUS_BAD_GATEWAY": 502, "HTTP_STATUS_SERVICE_UNAVAILABLE": 503, "HTTP_STATUS_GATEWAY_TIMEOUT": 504, "HTTP_STATUS_HTTP_VERSION_NOT_SUPPORTED": 505, "HTTP_STATUS_VARIANT_ALSO_NEGOTIATES": 506, "HTTP_STATUS_INSUFFICIENT_STORAGE": 507, "HTTP_STATUS_LOOP_DETECTED": 508, "HTTP_STATUS_BANDWIDTH_LIMIT_EXCEEDED": 509, "HTTP_STATUS_NOT_EXTENDED": 510, "HTTP_STATUS_NETWORK_AUTHENTICATION_REQUIRED": 511,
};

// The sensitiveHeaders symbol (used to flag never-index HPACK headers). Pure marker — real.
const sensitiveHeaders = Symbol("sensitiveHeaders");

function getDefaultSettings() {
  return {
    headerTableSize: 4096,
    enablePush: true,
    initialWindowSize: 65535,
    maxFrameSize: 16384,
    maxConcurrentStreams: 4294967295,
    maxHeaderSize: 65535,
    maxHeaderListSize: 65535,
    enableConnectProtocol: false,
  };
}

// RFC 7540 §6.5.1 SETTINGS payload: a sequence of (id:u16, value:u32) big-endian pairs. Only the
// fields present on `settings` are emitted, matching Node's ordering so the bytes are identical.
function getPackedSettings(settings = {}) {
  const entries = [];
  if (settings.headerTableSize !== undefined) entries.push([1, settings.headerTableSize]);
  if (settings.maxConcurrentStreams !== undefined) entries.push([3, settings.maxConcurrentStreams]);
  if (settings.initialWindowSize !== undefined) entries.push([4, settings.initialWindowSize]);
  if (settings.maxFrameSize !== undefined) entries.push([5, settings.maxFrameSize]);
  if (settings.maxHeaderListSize !== undefined) entries.push([6, settings.maxHeaderListSize]);
  else if (settings.maxHeaderSize !== undefined) entries.push([6, settings.maxHeaderSize]);
  if (settings.enablePush !== undefined) entries.push([2, settings.enablePush ? 1 : 0]);
  if (settings.enableConnectProtocol !== undefined) entries.push([8, settings.enableConnectProtocol ? 1 : 0]);

  const buf = Buffer.alloc(entries.length * 6);
  let off = 0;
  for (const [id, value] of entries) {
    const v = value >>> 0;
    buf[off] = (id >>> 8) & 0xff;
    buf[off + 1] = id & 0xff;
    buf[off + 2] = (v >>> 24) & 0xff;
    buf[off + 3] = (v >>> 16) & 0xff;
    buf[off + 4] = (v >>> 8) & 0xff;
    buf[off + 5] = v & 0xff;
    off += 6;
  }
  return buf;
}

function getUnpackedSettings(buf) {
  const b = Buffer.from(buf);
  if (b.length % 6 !== 0) {
    const err = new RangeError("Packed settings length must be a multiple of six");
    err.code = "ERR_HTTP2_INVALID_PACKED_SETTINGS_LENGTH";
    throw err;
  }
  const out = {};
  for (let i = 0; i < b.length; i += 6) {
    const id = b.readUInt16BE(i);
    const value = b.readUInt32BE(i + 2);
    switch (id) {
      case 1: out.headerTableSize = value; break;
      case 2: out.enablePush = value !== 0; break;
      case 3: out.maxConcurrentStreams = value; break;
      case 4: out.initialWindowSize = value; break;
      case 5: out.maxFrameSize = value; break;
      case 6: out.maxHeaderListSize = value; out.maxHeaderSize = value; break;
      case 8: out.enableConnectProtocol = value !== 0; break;
      default: break; // unknown settings are ignored
    }
  }
  return out;
}

function notSupported() {
  throw new Error("http2.performServerHandshake is not supported in lumen; use createServer or createSecureServer");
}

class ClientHttp2Stream extends Duplex {
  closed = false;

  constructor(session, id, headers, options = {}) {
    super({});
    transportWritableStates.add(this._writableState);
    this._writableState.deferWriteDispatch = true;
    this.session = session;
    this.id = id;
    this.sentHeaders = headers;
    this.rstCode = 0;
    this.destroyed = false;
    this._queuedData = [];
    this._headersEnded = !!options.endStream;
  }

  _write(chunk, encoding, callback) {
    if (this.closed || this._headersEnded) { callback(new Error("HTTP/2 stream is not writable")); return; }
    const bytes = chunk instanceof Uint8Array ? Buffer.from(chunk) : Buffer.from(String(chunk), encoding || "utf8");
    this.session._sendData(this.id, bytes, false, callback);
  }

  _final(callback) {
    if (!this._headersEnded && !this.closed) this.session._sendData(this.id, Buffer.alloc(0), true, callback);
    else callback();
  }

  close(code = constants.NGHTTP2_NO_ERROR, callback) {
    if (callback) this.once("close", callback);
    if (!this.closed) {
      this.rstCode = code >>> 0;
      const payload = Buffer.alloc(4);
      new DataView(payload.buffer, payload.byteOffset, 4).setUint32(0, this.rstCode);
      if (!this._queuedData) this.session._writeFrame(3, 0, this.id, payload);
      this._finish();
    }
    return this;
  }

  destroy(error) {
    if (this.closed) return this;
    this.destroyed = true;
    if (error) queueMicrotask(() => this.emit("error", error));
    return this.close(constants.NGHTTP2_CANCEL);
  }

  _finish() {
    if (this.closed) return;
    this.closed = true;
    this.push(null);
    this.session._streams.delete(this.id);
    this.session._waiting.delete(this.id);
    if (this._queuedData) {
      for (const {callback} of this._queuedData) queueMicrotask(() => callback(new Error("HTTP/2 stream closed")));
      this._queuedData = [];
    }
    this.session._drainRequests();
    queueMicrotask(() => this.emit("close"));
  }
}

class ClientHttp2Session extends EventEmitter {
  constructor(authority, options = {}, listener) {
    super();
    if (listener) this.once("connect", listener);
    this.type = constants.NGHTTP2_SESSION_CLIENT;
    this.connecting = true;
    this.closed = false;
    this.destroyed = false;
    this.encrypted = false;
    this.localSettings = { ...getDefaultSettings(), ...(options.settings || {}) };
    this.remoteSettings = getDefaultSettings();
    this._decoder = new codec.FrameDecoder();
    this._hpack = new codec.Hpack();
    this._streams = new Map();
    this._waiting = new Map();
    this._pending = [];
    this._nextStreamId = 1;
    this._continuation = null;

    const target = new URL(String(authority));
    if (target.protocol !== "http:" && target.protocol !== "https:") throw new TypeError(`Unsupported HTTP/2 protocol ${target.protocol}`);
    this.encrypted = target.protocol === "https:";
    const port = target.port ? Number(target.port) : this.encrypted ? 443 : 80;
    this.origin = target.origin;
    const transport = this.encrypted ? __builtins.get("tls") : __builtins.get("net");
    const socketOptions = this.encrypted
      ? { ...options, host: target.hostname, port, servername: options.servername || target.hostname, ALPNProtocols: ["h2"] }
      : { host: target.hostname, port };
    this.socket = options.createConnection ? options.createConnection(target, options) : transport.connect(socketOptions);
    this.socket.on("data", chunk => this._receive(chunk));
    this.socket.on("error", error => this._fail(error));
    this.socket.on("close", () => this._socketClosed());
    this.socket.once(this.encrypted ? "secureConnect" : "connect", () => {
      if (this.encrypted && this.socket.alpnProtocol !== "h2") {
        const error = new Error(`HTTP/2 ALPN negotiation failed (received ${this.socket.alpnProtocol || "none"})`);
        error.code = "ERR_HTTP2_ALPN_NEGOTIATION_FAILED";
        this._fail(error);
      } else this._connected();
    });
  }

  _connected() {
    if (this.destroyed) return;
    this.socket.write(Buffer.from("PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n"));
    this.connecting = false;
    this._writeFrame(4, 0, 0, getPackedSettings(this.localSettings));
    const pending = this._pending;
    this._pending = [];
    for (const send of pending) send();
    this._drainRequests();
    this.emit("connect", this, this.socket);
  }

  request(headers = {}, options = {}) {
    if (this.closed || this.destroyed) throw new Error("HTTP/2 session is closed");
    const normalized = { ...headers };
    if (normalized[":method"] === undefined) normalized[":method"] = "GET";
    if (normalized[":path"] === undefined) normalized[":path"] = "/";
    if (normalized[":scheme"] === undefined) normalized[":scheme"] = this.encrypted ? "https" : "http";
    if (normalized[":authority"] === undefined) normalized[":authority"] = new URL(this.origin).host;
    const prepared = codec.prepareHeaders(normalized);
    const id = this._nextStreamId;
    this._nextStreamId += 2;
    const clientStream = new ClientHttp2Stream(this, id, normalized, options);
    clientStream._preparedHeaders = prepared;
    this._streams.set(id, clientStream);
    this._waiting.set(id, clientStream);
    this._drainRequests();
    return clientStream;
  }

  _drainRequests() {
    if (this.connecting || this.destroyed || this.closed) return;
    // Map iteration preserves request order. Only streams that have sent
    // HEADERS count against the peer's current limit (which can be zero).
    for (const [id, stream] of this._waiting) {
      if (this._streams.size - this._waiting.size >= this.remoteSettings.maxConcurrentStreams) break;
      this._waiting.delete(id);
      const data = stream._queuedData;
      stream._queuedData = null;
      const prepared = stream._preparedHeaders || stream.sentHeaders;
      stream._preparedHeaders = null;
      this._sendHeaders(id, prepared, stream._headersEnded);
      for (const part of data) this._sendData(id, part.bytes, part.endStream, part.callback);
    }
  }

  _sendHeaders(streamId, headers, endStream) {
    const block = this._hpack.encode(headers);
    const max = this.remoteSettings.maxFrameSize || 16384;
    let offset = 0, first = true;
    do {
      const end = Math.min(offset + max, block.length);
      const final = end === block.length;
      const flags = (final ? 4 : 0) | (first && endStream ? 1 : 0);
      this._writeFrame(first ? 1 : 9, flags, streamId, block.subarray(offset, end));
      first = false;
      offset = end;
    } while (offset < block.length);
  }

  _sendData(streamId, bytes, endStream, callback) {
    const waiting = this._waiting.get(streamId);
    if (waiting) {
      waiting._queuedData.push({bytes, endStream, callback});
      return;
    }
    const max = this.remoteSettings.maxFrameSize || 16384;
    let offset = 0;
    do {
      const end = Math.min(offset + max, bytes.length);
      const final = end === bytes.length;
      this._writeFrame(0, final && endStream ? 1 : 0, streamId, bytes.subarray(offset, end));
      offset = end;
    } while (offset < bytes.length);
    queueMicrotask(callback);
  }

  _writeFrame(type, flags, streamId, payload) {
    if (this.destroyed) return;
    const frame = codec.encodeFrame(type, flags, streamId, payload);
    // Session control frames must follow the connection preface.
    if (this.connecting) this._pending.push(() => this.socket.write(frame));
    else this.socket.write(frame);
  }

  _receive(chunk) {
    let frames;
    try { frames = this._decoder.push(chunk); }
    catch (error) { this._fail(error); return; }
    for (const frame of frames) {
      try { this._handleFrame(frame); }
      catch (error) { this._fail(error); return; }
    }
  }

  _handleFrame(frame) {
    if (frame.type === 4) {
      if (!(frame.flags & 1)) {
        this.remoteSettings = { ...this.remoteSettings, ...getUnpackedSettings(frame.payload) };
        this._decoder.maxFrameSize = this.localSettings.maxFrameSize;
        this._writeFrame(4, 1, 0, Buffer.alloc(0));
        this._drainRequests();
        this.emit("remoteSettings", this.remoteSettings);
      } else this.emit("localSettings", this.localSettings);
      return;
    }
    if (frame.type === 6) {
      if (frame.payload.length !== 8) throw new Error("invalid HTTP/2 PING frame");
      if (!(frame.flags & 1)) this._writeFrame(6, 1, 0, frame.payload);
      else this.emit("ping", frame.payload);
      return;
    }
    if (frame.type === 7) {
      this.closed = true;
      const lastStreamID = frame.payload.length >= 4 ? frame.payload.readUInt32BE(0) & 0x7fffffff : 0;
      const errorCode = frame.payload.length >= 8 ? frame.payload.readUInt32BE(4) : constants.NGHTTP2_PROTOCOL_ERROR;
      this.emit("goaway", errorCode, lastStreamID, frame.payload.subarray(8));
      return;
    }
    const clientStream = this._streams.get(frame.streamId);
    if (!clientStream) return;
    if (frame.type === 1 || frame.type === 9) {
      if (frame.type === 1) this._continuation = { streamId: frame.streamId, chunks: [] };
      if (!this._continuation || this._continuation.streamId !== frame.streamId) throw new Error("invalid HTTP/2 CONTINUATION sequence");
      this._continuation.chunks.push(frame.payload);
      if (frame.flags & 4) {
        const rawHeaders = [];
        const headers = this._hpack.decode(Buffer.concat(this._continuation.chunks), rawHeaders);
        this._continuation = null;
        clientStream.emit(clientStream._responded ? "trailers" : "response", headers, frame.flags, rawHeaders);
        clientStream._responded = true;
      }
      if (frame.flags & 1) clientStream._finish();
    } else if (frame.type === 0) {
      if (frame.payload.length > 0) clientStream.push(frame.payload);
      if (frame.flags & 1) clientStream._finish();
    } else if (frame.type === 3) {
      clientStream.rstCode = frame.payload.readUInt32BE(0);
      clientStream.emit("aborted");
      clientStream._finish();
    }
  }

  ping(payload, callback) {
    if (typeof payload === "function") { callback = payload; payload = Buffer.alloc(8); }
    payload = Buffer.from(payload || Buffer.alloc(8));
    if (payload.length !== 8) throw new RangeError("HTTP/2 ping payload must be 8 bytes");
    if (callback) this.once("ping", response => callback(null, 0, response));
    this._writeFrame(6, 0, 0, payload);
    return true;
  }

  close(callback) {
    if (callback) this.once("close", callback);
    if (!this.closed) {
      this.closed = true;
      this._writeFrame(7, 0, 0, Buffer.alloc(8));
      this.socket.end();
    }
    return this;
  }

  destroy(error) { this._fail(error); return this; }
  ref() { this.socket.ref(); return this; }
  unref() { this.socket.unref(); return this; }

  _fail(error) {
    if (this.destroyed) return;
    this.destroyed = true;
    for (const clientStream of this._streams.values()) clientStream._finish();
    this.socket.destroy();
    if (error) queueMicrotask(() => this.emit("error", error));
  }

  _socketClosed() {
    if (!this.destroyed) this.destroyed = true;
    for (const clientStream of this._streams.values()) clientStream._finish();
    this.emit("close");
  }
}

function connect(authority, options, listener) {
  if (typeof options === "function") { listener = options; options = {}; }
  return new ClientHttp2Session(authority, options || {}, listener);
}

// Send only the active admitted write before resetting. Pending or still
// corked writes must never reach the peer. _sendData writes synchronously;
// its completion is deferred and dispatchWrite prevents a second submission.
function dispatchHttp2Active(...states) {
  // The two public writable surfaces address the same HTTP/2 stream. The
  // first unresolved write owns the admitted prefix, even if still corked.
  let first, owner, pendingEntry;
  for (const state of states) {
    if (!state) continue;
    const firstWrite = entry => entry?.kind === "batch"
      ? entry.batch.find(item => !item.completed) : entry?.kind === "write" && !entry.completed ? entry : undefined;
    // The finishing write remains active during its own user callback.
    // It no longer owns the admitted prefix, but pending entries still do.
    const active = firstWrite(state.active);
    const pending = active ? undefined : state.pending[state.pendingIndex];
    const entry = active || firstWrite(pending);
    const corked = state.corkBuffer[0];
    const candidate = !entry || (corked && corked.admission < entry.admission) ? corked : entry;
    if (candidate && (!first || candidate.admission < first.admission)) {
      first = candidate;
      owner = state;
      pendingEntry = candidate === entry ? pending : undefined;
    }
  }
  if (!first) return;
  if (pendingEntry) {
    // Destruction is about to clear the queues. Promote exactly the admitted
    // next entry while the previous completion callback is still on-stack.
    owner.pending[owner.pendingIndex++] = undefined;
    if (owner.pendingIndex === owner.pending.length)
      owner.pending.length = owner.pendingIndex = 0;
    owner.active = pendingEntry;
  }
  if ((owner.active === first || owner.active?.batch?.includes(first)) && !owner.active.dispatched)
    owner.dispatch();
}

// HTTP/2 destruction cancels only its own writable queues. A dispatched DATA
// callback succeeds on a normal reset; Node reports the destruction error
// instead when an error reset occurs before that callback settles.
function cancelHttp2Writes(owners, error) {
  const writes = [], endCallbacks = [];
  const canceled = error || Object.assign(new Error("Cannot write to a destroyed stream"), {code: "ERR_STREAM_DESTROYED"});
  for (const owner of owners) {
    if (!owner) continue;
    const state = owner._writableState;
    if (state.cancelHttp2Writes) continue;
    const entries = (state.active ? [state.active] : [])
      .concat(state.pending.slice(state.pendingIndex), state.corkBuffer);
    state.active = null;
    state.pending = [];
    state.pendingIndex = 0;
    state.corkBuffer = [];
    state.corked = 0;
    state.length = 0;
    state.needDrain = false;
    state.destroyed = true;
    state.cancelHttp2Writes = true;
    owner.writable = false;
    // The raw stream emits the transport error; the compatibility response
    // closes with its normal finish notification. Keep its error state
    // separate while rejecting its queued writes with the same reason.
    state.errored = owner instanceof ServerHttp2Stream ? error || null : null;
    const liveTransport = owner instanceof ServerHttp2Stream ? !owner.session.destroyed : !owner.stream.session.destroyed;
    const reject = (entry, dispatched) => {
      if (entry.kind === "finish") return; // end callbacks are tracked separately.
      const callback = entry.cb;
      entry.cb = null;
      entry.length = 0;
      if (callback) writes.push({callback, admission: entry.admission,
        error: dispatched && liveTransport && !error ? undefined : canceled});
    };
    for (const entry of entries) {
      if (entry.kind === "batch") {
        for (const item of entry.batch) reject(item, entry.dispatched);
      } else reject(entry, entry.dispatched);
    }
    const callbacks = state.endCallbacks.splice(0);
    if (owner instanceof ServerHttp2Stream) endCallbacks.push(...callbacks);
  }
  writes.sort((a, b) => (a.admission ?? 0) - (b.admission ?? 0));
  for (const write of writes) queueMicrotask(() => write.callback(write.error));
  for (const callback of endCallbacks) queueMicrotask(() => callback(canceled));
}

class Http2AbortError extends Error {
  constructor(cause) {
    super("The operation was aborted");
    this.name = "AbortError";
    this.code = "ABORT_ERR";
    this.cause = cause;
  }
}

function invalidHttp2Stream() {
  return Object.assign(new Error("The stream has been destroyed"), {code: "ERR_HTTP2_INVALID_STREAM"});
}

function http2WriteAfterEnd() {
  return Object.assign(new Error("write after end"), {code: "ERR_STREAM_WRITE_AFTER_END"});
}

function rejectedHttp2Write(stream, callback) {
  if (callback) {
    const error = stream._writableState.ended
      ? http2WriteAfterEnd()
      : Object.assign(new Error("Cannot call write after a stream was destroyed"), {code: "ERR_STREAM_DESTROYED"});
    queueMicrotask(() => callback(error));
  }
  return false;
}

// The compatibility response owns a separate writable queue in Lumen.
// Keep its lifecycle private and independent of the raw public flags.
const compatibilityResponses = new WeakMap();
// Raw close delivery and header END_STREAM are protocol lifecycle facts,
// independent of the writable queue's public ended/destroyed flags.
const deliveredServerCloses = new WeakSet();
const headerEndedServerStreams = new WeakSet();

class ServerHttp2Stream extends Duplex {
  closed = false;

  constructor(session, id, headers) {
    super({});
    transportWritableStates.add(this._writableState);
    this._writableState.deferWriteDispatch = true;
    this.session = session;
    this.id = id;
    this.headers = headers;
    this._localWindowSize = session.localSettings.initialWindowSize;
    this.sentHeaders = undefined;
    this.headersSent = false;
    this.destroyed = false;
    this.rstCode = 0;
    transportAbortHandlers.set(this, reason => this.destroy(new Http2AbortError(reason)));
    http2WriteAdmissions.set(this._writableState, {next: 0});
  }

  get state() { return { localWindowSize: this._localWindowSize }; }

  respond(headers = {}, options = {}) {
    if (this.destroyed) throw invalidHttp2Stream();
    if (this.headersSent) throw new Error("Response headers already sent");
    const normalized = { ...headers };
    // Node coerces the final status to an integer and defaults zero to 200.
    const status = (normalized[":status"] | 0) || 200;
    if (status < 200 || status > 599) {
      const error = new RangeError(`Invalid status code: ${status}`);
      error.code = "ERR_HTTP2_STATUS_INVALID";
      throw error;
    }
    normalized[":status"] = status;
    const prepared = codec.prepareHeaders(normalized);
    this.sentHeaders = normalized;
    this.headersSent = true;
    this.session._sendHeaders(this.id, prepared, !!options.endStream);
    if (options.endStream) headerEndedServerStreams.add(this);
    return this;
  }

  respondWithFD(fd, headers = {}, options = {}) {
    const descriptor = typeof fd === "number" ? fd : fd?.fd;
    if (!Number.isInteger(descriptor) || descriptor < 0) throw new TypeError("Invalid file descriptor");
    this._respondFile(descriptor, headers, options, false);
  }

  respondWithFile(path, headers = {}, options = {}) {
    this._respondFile(path, headers, options, true);
  }

  _respondFile(source, headers, options, own) {
    if (this.destroyed) throw invalidHttp2Stream();
    if (this.headersSent || this._filePending) throw new Error("Response headers already sent");
    const fs = __builtins.get("fs");
    const {offset = 0, length, statCheck, onError} = options;
    if (!Number.isSafeInteger(offset) || offset < 0 ||
        (length !== undefined && (!Number.isSafeInteger(length) || length < 0))) {
      throw new RangeError("Invalid file range");
    }
    const fields = {...headers};
    this._filePending = true;
    queueMicrotask(() => {
      let fd;
      const release = () => {
        if (own && fd !== undefined) {
          const opened = fd;
          fd = undefined;
          fs.closeSync(opened);
        }
      };
      const fail = error => {
        this._filePending = false;
        release();
        if (own && !this.headersSent && typeof onError === "function") onError.call(this, error);
        else this.destroy(error);
      };
      try {
        this._filePending = false;
        if (this.closed || this.destroyed) return;
        fd = own ? fs.openSync(source, "r") : source;
        const stat = fs.fstatSync(fd);
        if (!stat.isFile()) throw new Error("Expected a regular file");
        const range = {offset, length: length ?? Math.max(0, stat.size - offset)};
        if (statCheck && statCheck.call(this, stat, fields, range) === false) {
          release();
          return;
        }
        let position = range.offset;
        let remaining = Math.min(range.length, Math.max(0, stat.size - position));
        if (!Number.isSafeInteger(position) || position < 0 || !Number.isSafeInteger(remaining) || remaining < 0)
          throw new RangeError("Invalid file range");
        fields["content-length"] = String(remaining);
        this.respond(fields);
        const next = error => {
          if (error) return fail(error);
          try {
            if (this.closed || this.destroyed) return release();
            if (!remaining || this.headers[":method"] === "HEAD") {
              release();
              this.end();
              return;
            }
            const buffer = Buffer.alloc(Math.min(remaining, 16384));
            const n = fs.readSync(fd, buffer, 0, buffer.length, position);
            if (!n) throw new Error("Unexpected end of file");
            position += n;
            remaining -= n;
            this.write(buffer.subarray(0, n), next);
          } catch (err) { fail(err); }
        };
        next();
      } catch (err) { fail(err); }
    });
  }

  additionalHeaders(headers) {
    if (this.destroyed) throw invalidHttp2Stream();
    this.session._sendHeaders(this.id, codec.prepareHeaders(headers), false);
  }

  write(chunk, encoding, callback) {
    if (this.destroyed)
      return rejectedHttp2Write(this, typeof encoding === "function" ? encoding : callback);
    return super.write(chunk, encoding, callback);
  }

  end(chunk, encoding, callback) {
    if (!this.destroyed) return super.end(chunk, encoding, callback);
    if (typeof chunk === "function") { callback = chunk; chunk = null; }
    else if (typeof encoding === "function") callback = encoding;
    if (chunk != null) rejectedHttp2Write(this, callback);
    else if (callback) queueMicrotask(() => callback());
    return this;
  }

  _write(chunk, encoding, callback) {
    if (this.destroyed) return;
    if (!this.headersSent) this.respond();
    const bytes = chunk instanceof Uint8Array ? Buffer.from(chunk) : Buffer.from(String(chunk), encoding || "utf8");
    this.session._sendData(this.id, bytes, false, callback);
  }

  _final(callback) {
    if (this.destroyed) return;
    if (!this.headersSent) this.respond();
    this.session._sendData(this.id, Buffer.alloc(0), true, callback);
  }

  close(code = constants.NGHTTP2_NO_ERROR, callback) {
    if (callback) this.once("close", callback);
    if (!this.closed) {
      this.rstCode = code >>> 0;
      const payload = Buffer.alloc(4);
      payload.writeUInt32BE(this.rstCode, 0);
      this.session._writeFrame(3, 0, this.id, payload);
      this._close();
    }
    return this;
  }

  destroy(error) {
    if (this.destroyed) return this;
    const response = compatibilityResponses.get(this);
    if (response) {
      const destination = http2CompatibilityDestinations.get(response);
      destination.reset = true;
      for (const observe of destination.resetObservers) observe();
    }
    if (!this.closed && !this.session.destroyed) {
      dispatchHttp2Active(this._writableState, response?._writableState);
      if (this.destroyed) return this; // User code may reenter during dispatch.
    }
    this.destroyed = true;
    this._readableState.destroyed = true;
    this._readableState.buffer = [];
    this._readableState.length = 0;
    this.readable = false;
    cancelHttp2Writes([this, response], error);
    const wasClosed = this.closed;
    if (!wasClosed) {
      this.closed = true;
      this.rstCode = error instanceof Http2AbortError ? constants.NGHTTP2_CANCEL
        : error ? constants.NGHTTP2_INTERNAL_ERROR : constants.NGHTTP2_NO_ERROR;
      const payload = Buffer.alloc(4);
      payload.writeUInt32BE(this.rstCode, 0);
      this.session._writeFrame(3, 0, this.id, payload);
      this.session._streams.delete(this.id);
      this._queueClose();
      if (!headerEndedServerStreams.has(this) && !this._writableState.ended && !response?._writableState.ended)
        this.emit("aborted");
    }
    if (!error) this._writableState.ended = true;
    // A prior close() may have already delivered the only raw close event.
    // Finish the actual response independently without replaying raw close.
    if (response && deliveredServerCloses.has(this)) response._finishDestroyed();
    return this;
  }

  _remoteEnd() { if (!this.destroyed && !this.readableEnded) this.push(null); }

  _queueClose() {
    queueMicrotask(() => {
      // close() can race the first destroy(error) in the same turn. Read its
      // recorded error here, before the one already scheduled close event.
      const error = this.destroyed ? this._writableState.errored : undefined;
      try { if (error) this.emit("error", error); }
      finally {
        deliveredServerCloses.add(this);
        this.emit("close");
      }
    });
  }
  _close() {
    if (this.closed) return;
    this.closed = true;
    this.session._streams.delete(this.id);
    this._queueClose();
  }
}

class ServerHttp2Session extends EventEmitter {
  constructor(server, socket, options = {}) {
    super();
    this.type = constants.NGHTTP2_SESSION_SERVER;
    this.server = server;
    this.socket = socket;
    this.encrypted = !!socket.encrypted;
    this.connecting = false;
    this.closed = false;
    this.destroyed = false;
    this.localSettings = { ...getDefaultSettings(), ...(options.settings || {}) };
    this.remoteSettings = getDefaultSettings();
    this._decoder = new codec.FrameDecoder();
    this._hpack = new codec.Hpack();
    this._streams = new Map();
    this._lastAcceptedStreamId = 0;
    this._continuation = null;
    this._preface = Buffer.alloc(0);
    socket.on("data", chunk => this._receive(chunk));
    socket.on("error", error => this._fail(error));
    socket.on("close", () => this._socketClosed());
    // RFC 9113 §6.5.2 forbids servers from sending the default SETTINGS_ENABLE_PUSH value of 1.
    this._writeFrame(4, 0, 0, getPackedSettings({ ...this.localSettings, enablePush: undefined }));
  }

  _receive(chunk) {
    if (this._preface !== null) {
      this._preface = Buffer.concat([this._preface, Buffer.from(chunk)]);
      if (this._preface.length < 24) return;
      const expected = "PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";
      if (this._preface.subarray(0, 24).toString() !== expected) { this._fail(new Error("invalid HTTP/2 client preface")); return; }
      chunk = this._preface.subarray(24);
      this._preface = null;
    }
    let frames;
    try { frames = this._decoder.push(chunk); }
    catch (error) { this._fail(error); return; }
    for (const frame of frames) {
      try { this._handleFrame(frame); }
      catch (error) { this._fail(error); return; }
    }
  }

  _handleFrame(frame) {
    if (frame.type === 4) {
      if (!(frame.flags & 1)) {
        this.remoteSettings = { ...this.remoteSettings, ...getUnpackedSettings(frame.payload) };
        this._writeFrame(4, 1, 0, Buffer.alloc(0));
        this.emit("remoteSettings", this.remoteSettings);
      } else this.emit("localSettings", this.localSettings);
      return;
    }
    if (frame.type === 6) {
      if (frame.payload.length !== 8) throw new Error("invalid HTTP/2 PING frame");
      if (!(frame.flags & 1)) this._writeFrame(6, 1, 0, frame.payload);
      else this.emit("ping", frame.payload);
      return;
    }
    if (frame.type === 7) { this.closed = true; this.socket.end(); return; }
    if (frame.type === 1 || frame.type === 9) {
      if (frame.type === 1) this._continuation = { streamId: frame.streamId, chunks: [], endStream: !!(frame.flags & 1) };
      if (!this._continuation || this._continuation.streamId !== frame.streamId) throw new Error("invalid HTTP/2 CONTINUATION sequence");
      this._continuation.chunks.push(frame.payload);
      if (frame.flags & 4) {
        const rawHeaders = [];
        const headers = this._hpack.decode(Buffer.concat(this._continuation.chunks), rawHeaders);
        const endStream = this._continuation.endStream;
        this._continuation = null;
        let serverStream = this._streams.get(frame.streamId);
        if (!serverStream) {
          // Client stream IDs open monotonically. A lower, removed ID cannot
          // open again; late trailers still update the shared HPACK table above.
          if (frame.streamId <= this._lastAcceptedStreamId) return;
          this._lastAcceptedStreamId = frame.streamId;
          serverStream = new ServerHttp2Stream(this, frame.streamId, headers);
          this._streams.set(frame.streamId, serverStream);
          this.server.emit("stream", serverStream, headers, frame.flags, rawHeaders);
          this.server._emitRequest(serverStream, headers, rawHeaders);
        } else serverStream.emit("trailers", headers, frame.flags, rawHeaders);
        if (endStream) serverStream._remoteEnd();
      }
      return;
    }
    const serverStream = this._streams.get(frame.streamId);
    if (!serverStream) return;
    if (frame.type === 0) {
      // Flow control counts the entire DATA payload, including padding.
      // Update before push, which can deliver data synchronously.
      serverStream._localWindowSize -= frame.length;
      serverStream.push(frame.payload);
      if (frame.flags & 1) serverStream._remoteEnd();
    } else if (frame.type === 3) {
      serverStream.rstCode = frame.payload.readUInt32BE(0);
      // Commit the peer's reset before user listeners can reenter destroy.
      serverStream._close();
      try { serverStream.emit("aborted"); }
      finally { serverStream.destroy(); }
    }
  }

  _sendHeaders(streamId, headers, endStream) {
    const block = this._hpack.encode(headers);
    const max = this.remoteSettings.maxFrameSize || 16384;
    let offset = 0, first = true;
    do {
      const end = Math.min(offset + max, block.length);
      const final = end === block.length;
      this._writeFrame(first ? 1 : 9, (final ? 4 : 0) | (first && endStream ? 1 : 0), streamId, block.subarray(offset, end));
      first = false;
      offset = end;
    } while (offset < block.length);
  }

  _sendData(streamId, bytes, endStream, callback) {
    const max = this.remoteSettings.maxFrameSize || 16384;
    let offset = 0;
    do {
      const end = Math.min(offset + max, bytes.length);
      this._writeFrame(0, end === bytes.length && endStream ? 1 : 0, streamId, bytes.subarray(offset, end));
      offset = end;
    } while (offset < bytes.length);
    queueMicrotask(callback);
  }

  _writeFrame(type, flags, streamId, payload) { if (!this.destroyed) this.socket.write(codec.encodeFrame(type, flags, streamId, payload)); }
  close(callback) { if (callback) this.once("close", callback); this.closed = true; this._writeFrame(7, 0, 0, Buffer.alloc(8)); this.socket.end(); return this; }
  destroy(error) { this._fail(error); return this; }
  ref() { this.socket.ref(); return this; }
  unref() { this.socket.unref(); return this; }
  _fail(error) { if (this.destroyed) return; this.destroyed = true; this.socket.destroy(); if (error) this.server.emit("sessionError", error, this); }
  _socketClosed() { this.destroyed = true; for (const value of this._streams.values()) value._close(); this.emit("close"); }
}

class Http2ServerRequest extends Readable {
  constructor(stream, headers, rawHeaders = []) {
    super({});
    this.stream = stream;
    this.headers = headers;
    this.rawHeaders = rawHeaders;
    this.method = headers[":method"];
    this.url = headers[":path"];
    this.authority = headers[":authority"];
    this.socket = stream.session.socket;
    stream.on("data", chunk => this.push(chunk));
    stream.on("end", () => this.push(null));
    stream.on("aborted", () => this.emit("aborted"));
  }
}
const HTTP_TOKEN = /^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/;
let warnedConnectionHeader = false;

class Http2ServerResponse extends Writable {
  constructor(stream) {
    super({});
    transportWritableStates.add(this._writableState);
    this._writableState.deferWriteDispatch = true;
    this.stream = stream;
    this.statusCode = 200;
    this._headers = Object.create(null);
    this._destroyedFinished = false;
    transportAbortHandlers.set(this, reason => this.destroy(new Http2AbortError(reason)));
    stream.on("aborted", () => {
      if (stream.destroyed) this._cancelDestroyedWrites();
    });
    stream.on("close", () => {
      if (stream.destroyed) {
        this._cancelDestroyedWrites();
        this._finishDestroyed();
      }
    });
  }
  get headersSent() { return this.stream.headersSent; }
  _checkHeadersMutable() {
    if (this.headersSent) {
      const error = new Error("Response has already been initiated.");
      error.code = "ERR_HTTP2_HEADERS_SENT";
      throw error;
    }
  }
  _headerName(name) {
    if (typeof name !== "string") {
      const error = new TypeError("Header name must be a string");
      error.code = "ERR_INVALID_ARG_TYPE";
      throw error;
    }
    return name.trim().toLowerCase();
  }
  _mutableHeaderName(name) {
    const lower = this._headerName(name);
    this._checkHeadersMutable();
    return lower;
  }
  _validatedHeader(name, value) {
    const lower = this._mutableHeaderName(name);
    if (lower.startsWith(":")) {
      const error = new TypeError("Cannot set HTTP/2 pseudo-headers.");
      error.code = "ERR_HTTP2_PSEUDOHEADER_NOT_ALLOWED";
      throw error;
    }
    if (!HTTP_TOKEN.test(lower)) {
      const error = new TypeError(`Header name must be a valid HTTP token ["${lower}"]`);
      error.code = "ERR_INVALID_HTTP_TOKEN";
      throw error;
    }
    if (value === undefined || value === null) {
      const error = new TypeError(`Invalid value "${value}" for header "${lower}"`);
      error.code = "ERR_HTTP2_INVALID_HEADER_VALUE";
      throw error;
    }
    return lower;
  }
  _dropConnectionHeader(key) {
    if (key !== "connection") return false;
    if (!warnedConnectionHeader) {
      warnedConnectionHeader = true;
      if (typeof process !== "undefined" && typeof process.emitWarning === "function") {
        process.emitWarning(
          "The provided connection header is not valid, the value will be dropped from the header and will never be in use.",
          "UnsupportedWarning",
        );
      }
    }
    return true;
  }
  setHeader(name, value) {
    const key = this._validatedHeader(name, value);
    if (this._dropConnectionHeader(key)) return;
    this._headers[key] = value;
  }
  appendHeader(name, value) {
    const key = this._validatedHeader(name, value);
    if (this._dropConnectionHeader(key)) return;
    if (!Object.hasOwn(this._headers, key)) {
      this._headers[key] = value;
    } else {
      const current = this._headers[key];
      this._headers[key] = Array.isArray(current) ? current.concat(value) : [current].concat(value);
    }
  }
  getHeader(name) { return this._headers[this._headerName(name)]; }
  getHeaderNames() { return Object.keys(this._headers); }
  getHeaders() { return Object.assign(Object.create(null), this._headers); }
  hasHeader(name) { return Object.hasOwn(this._headers, this._headerName(name)); }
  removeHeader(name) { delete this._headers[this._mutableHeaderName(name)]; }
  writeHead(statusCode, statusMessage, headers) {
    if (this.stream.closed || this.stream.destroyed) return this;
    this._checkHeadersMutable();
    if (typeof statusMessage !== "string" && headers === undefined) headers = statusMessage;
    if (Array.isArray(headers)) {
      const seen = new Set();
      if (headers.length > 0 && Array.isArray(headers[0])) {
        for (const entry of headers) {
          if (!Array.isArray(entry) || entry.length !== 2) {
            const error = new TypeError("Headers array must contain [name, value] tuples or flat name/value pairs");
            error.code = "ERR_INVALID_ARG_VALUE";
            throw error;
          }
          const [name, value] = entry;
          const key = this._headerName(name);
          if (seen.has(key)) this.appendHeader(name, value);
          else { this.setHeader(name, value); seen.add(key); }
        }
      } else {
        if (headers.length % 2 !== 0) {
          const error = new TypeError("Raw headers array must have an even length");
          error.code = "ERR_INVALID_ARG_VALUE";
          throw error;
        }
        for (let i = 0; i < headers.length; i += 2) {
          const name = headers[i], value = headers[i + 1];
          const key = this._headerName(name);
          if (seen.has(key)) this.appendHeader(name, value);
          else { this.setHeader(name, value); seen.add(key); }
        }
      }
    } else if (typeof headers === "object" && headers !== null) {
      for (const key of Object.keys(headers)) this.setHeader(key, headers[key]);
    }
    this.statusCode = statusCode;
    this._sendHeaders();
    return this;
  }
  flushHeaders() { this._sendHeaders(); }
  _sendHeaders() {
    if (!this.headersSent && !this.stream.closed && !this.stream.destroyed)
      this.stream.respond({ ":status": this.statusCode, ...this._headers });
  }
  write(chunk, encoding, callback) {
    const done = typeof encoding === "function" ? encoding : callback;
    // Unlike other writables, Node reports a write after end() here before it
    // looks at the chunk, and resets the stream instead of emitting an error.
    if (this._writableState.ended) {
      const error = http2WriteAfterEnd();
      if (done) queueMicrotask(() => done(error));
      this.stream.destroy(error);
      return false;
    }
    this._sendHeaders();
    // Like Node, commit the compatibility head before rejecting a null
    // chunk. Do not enqueue it or invoke its callback.
    if (chunk === null) {
      const error = new TypeError("May not write null values to stream");
      error.code = "ERR_STREAM_NULL_VALUES";
      throw error;
    }
    if (this.stream.destroyed) return rejectedHttp2Write(this.stream, done);
    return super.write(chunk, encoding, callback);
  }
  end(chunk, encoding, callback) {
    if (this.stream.destroyed) {
      this._cancelDestroyedWrites();
      if (typeof chunk === "function") callback = chunk;
      else if (typeof encoding === "function") callback = encoding;
      if (this._writableState.ended) {
        if (callback) this.stream.closed && this._destroyedFinished
          ? queueMicrotask(() => callback()) : this.once("close", callback);
      } else {
        this._writableState.ended = true;
        const raw = this.stream._writableState;
        this._finishDestroyed(raw.errored && !raw.ended && !this._destroyedFinished
          ? undefined : callback);
      }
      return this;
    }
    if (!this._writableState.ended) this._sendHeaders();
    return super.end(chunk, encoding, callback);
  }
  destroy(error) {
    if (this.stream.destroyed) this._cancelDestroyedWrites();
    else this.stream.destroy(error);
    // Also cover already-delivered close for separately constructed wrappers.
    if (deliveredServerCloses.has(this.stream)) this._finishDestroyed();
    return this;
  }
  _cancelDestroyedWrites() {
    if (!this._writableState.cancelHttp2Writes)
      cancelHttp2Writes([this], this.stream._writableState.errored);
  }
  _finishDestroyed(callback) {
    if (this._destroyedFinished) {
      if (callback) queueMicrotask(() => callback());
      return;
    }
    this._destroyedFinished = true;
    if (!this._writableState.finished) this.emit("finish");
    if (callback) callback();
    this.emit("close");
  }
  _write(chunk, encoding, callback) {
    if (this.stream.destroyed) return;
    this._sendHeaders();
    this.stream._write(chunk, encoding, callback);
  }
  _writev(entries, callback) {
    if (this.stream.destroyed) return;
    this._sendHeaders();
    // Writable has decoded the chunks. Admit the uncorked batch as one
    // write so a reset cannot split it between deferred callbacks.
    const bytes = Buffer.concat(entries.map(entry => entry.chunk));
    this.stream.session._sendData(this.stream.id, bytes, false, callback);
  }
  _final(callback) {
    if (this.stream.destroyed) return;
    this._sendHeaders();
    this.stream._final(callback);
  }
}

class Http2Server extends EventEmitter {
  constructor(options = {}, requestListener, secure = false) {
    super();
    if (typeof options === "function") { requestListener = options; options = {}; }
    this.options = options || {};
    this._secure = secure;
    this._server = null;
    if (requestListener) this.on("request", requestListener);
  }
  listen(...args) {
    const transport = __builtins.get(this._secure ? "tls" : "net");
    this._server = transport.createServer(this.options, socket => {
      const session = new ServerHttp2Session(this, socket, this.options);
      this.emit("session", session);
    });
    for (const event of ["listening", "close", "error"]) this._server.on(event, (...values) => this.emit(event, ...values));
    this._server.listen(...args);
    return this;
  }
  _emitRequest(stream, headers, rawHeaders) {
    if (!this.listenerCount("request")) return;
    const request = new Http2ServerRequest(stream, headers, rawHeaders);
    const response = new Http2ServerResponse(stream);
    compatibilityResponses.set(stream, response);
    http2CompatibilityDestinations.set(response, {reset: stream.destroyed, resetObservers: new Set()});
    // Node's request/response adapter consumes transport errors without
    // emitting a second error on the response. Raw-only streams remain
    // ordinary EventEmitters; explicit raw listeners still receive errors.
    stream.on("error", () => {});
    http2WriteAdmissions.set(response._writableState, http2WriteAdmissions.get(stream._writableState));
    this.emit("request", request, response);
  }
  address() { return this._server && this._server.address(); }
  close(callback) { if (!this._server) { if (callback) queueMicrotask(callback); return this; } this._server.close(callback); return this; }
  getConnections(callback) { return this._server.getConnections(callback); }
  ref() { if (this._server) this._server.ref(); return this; }
  unref() { if (this._server) this._server.unref(); return this; }
}

function createServer(options, listener) { return new Http2Server(options, listener, false); }
function createSecureServer(options = {}, listener) {
  return new Http2Server({ ...options, ALPNProtocols: ["h2"] }, listener, true);
}

__builtins.set("http2", {
  // real, transport-free
  constants,
  sensitiveHeaders,
  getDefaultSettings,
  getPackedSettings,
  getUnpackedSettings,
  createServer,
  createSecureServer,
  connect,
  performServerHandshake: notSupported,
  Http2ServerRequest,
  Http2ServerResponse,
  ClientHttp2Session,
  ClientHttp2Stream,
  ServerHttp2Session,
  ServerHttp2Stream,
  Http2Server,
});
