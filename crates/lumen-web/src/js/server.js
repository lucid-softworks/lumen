// Lumen.serve — an HTTP server over the native __http_server ops (see server.rs).
//
// WinterCG note: the Minimum Common API standardizes fetch/Request/Response/URL/AbortSignal but
// NOT a server. This follows the cross-runtime `serve(handler)` convention shared by Deno.serve,
// Bun.serve, and Cloudflare Workers: the handler is `(request, info) => Response | Promise<Response>`,
// taking a standard `Request` and returning a standard `Response`. HTTP/1.1 connections can be reused
// unless either side opts out. There is no request/response body
// streaming (bodies are buffered), HTTP/2, or TLS/https. See server.rs for the wire + concurrency
// limits.
//
// Forms:
//   Lumen.serve(handler)
//   Lumen.serve(handler, { port, hostname, onListen, onError, signal })
//   Lumen.serve({ port, hostname, onListen, onError, signal }, handler)
//   Lumen.serve({ fetch, port, hostname, onListen, onError, signal })   // Deno object form
//   Lumen.serve(app)   // any object with a .fetch(request) method, e.g. a Hono app
//
// The last form reads only port/hostname/onListen/signal off the object; onError is deliberately
// NOT read from it, so a framework method (e.g. Hono's app.onError) can't be mistaken for a serve
// option. To set onError with an app, pass it explicitly: Lumen.serve(app.fetch, { onError }).

const headersWirePairs = Headers.prototype._wirePairs;
const responseBytes = Response.prototype.bytes;
const responseConsume = Response.prototype._consume;
const __servers = new Map(); // serverId -> { handler, onError, resolveFinished }

// Response.error() has status 0 and cannot be written to an HTTP connection.
function __isHttpResponse(response) {
  return response instanceof Response && Number.isInteger(response.status)
    && response.status >= 100 && response.status <= 999;
}

// Runs when request.signal is first read. The client can already be gone by then.
function __watchDisconnect(conn) {
  if (__http_server.watch(conn.connId, () => __abortRequest(conn))) __abortRequest(conn);
}

function __abortRequest(conn) {
  const { request } = conn;
  if (!request || conn.upgraded) return;
  // Create an unread signal here, so that a later first read finds it aborted.
  const signal = requestSignals.get(request) ?? createRequestSignal(request);
  signal._doAbort(new DOMException("The connection was closed.", "AbortError"));
}

// The single native accept callback for every server. `connId < 0` signals the listener stopped.
async function __dispatch(serverId, connId, method, url, headerPairs, bodyBytes, remoteHost, remotePort, head) {
  const entry = __servers.get(serverId);
  if (connId === -2) return; // Socket was closed before JS dispatch.
  if (connId < 0) {
    if (entry) {
      __servers.delete(serverId);
      entry.stopped = true;
      if (entry.active.size === 0) entry.resolveFinished();
    }
    return;
  }
  if (!entry) return; // server was closed but a connection slipped through — drop it

  const conn = { connId, remoteAddress: remoteHost, remotePort, upgraded: false, request: null };
  entry.active.add(conn);
  let writing = false;
  try {
    if (method === "") {
      if (entry.onInvalidHeader?.(() => { __http_server.detach(connId); return connId; })) return;
      await new Promise((resolve, reject) => {
        __http_server.respond(connId, 400, "Bad Request", [], new Uint8Array(0), resolve, reject);
      }).catch(() => {});
      return;
    }
    let response;
    try {
      const request = makeServerRequest(url, method, headerPairs, bodyBytes);
      const fields = headerFields.get(request.headers);
      conn.request = request;
      conn.url = request.url;
      conn.method = request.method;
      conn.key = fields.get("sec-websocket-key")?.value ?? null;
      serverConnections.set(request, conn);
      const info = { remoteAddr: { transport: "tcp", hostname: remoteHost, port: remotePort } };
      if (fields.has("upgrade")) {
        info.takeUpgrade = () => {
          if (conn.upgraded) throw new Error("Connection already upgraded");
          conn.upgraded = true;
          __http_server.detach(connId);
          return { connId, head };
        };
      }
      response = await entry.handler(request, info);
      // An upgraded connection's socket now belongs to the WebSocket machinery; there is nothing
      // to respond with (the 101 already went out in the upgrade op).
      if (conn.upgraded) return;
      if (!__isHttpResponse(response)) {
        throw new TypeError("serve handler did not return a Response");
      }
    } catch (err) {
      if (conn.upgraded) return; // handler threw after handing the socket over
      response = undefined;
      if (entry.onError) {
        try {
          const recovered = await entry.onError(err);
          if (__isHttpResponse(recovered)) response = recovered;
        } catch {
          // User error handling failed; send the generic response below.
        }
      } else {
        console.error(err);
      }
      if (response === undefined) {
        response = new Response("Internal Server Error", { status: 500 });
      }
    }

    let bodyOut;
    try {
      const bytes = response.bytes;
      if (bytes !== responseBytes) {
        bodyOut = await Reflect.apply(bytes, response, []);
      } else {
        const consume = response._consume;
        if (consume === responseConsume && !response[kConsumed] &&
            response[kNetwork] === undefined && response[kSourceStream] === undefined) {
          bodyOut = consumeBufferedBody(response);
        } else {
          bodyOut = await Reflect.apply(consume, response, []);
        }
      }
    } catch {
      bodyOut = new Uint8Array(0);
    }

    // Native completion owns cleanup once the write has been submitted. Keep
    // the connection active until then so shutdown drains outstanding writes.
    // respond copies the fields synchronously. Only public callers need a
    // defensive snapshot of the pairs. Respect custom header serializers.
    const fieldsOut = response.headers;
    const wirePairs = fieldsOut._wirePairs;
    const headers = wirePairs === headersWirePairs
      ? rawHeaderFields.get(fieldsOut)
      : Reflect.apply(wirePairs, fieldsOut, []);
    try {
      __http_server.respond(connId, response.status, response.statusText, headers, bodyOut,
        () => __finishRequest(entry, conn),
        () => {
          try { __abortRequest(conn); }
          finally { __finishRequest(entry, conn); }
        });
      writing = true;
    } catch {
      __abortRequest(conn);
    }
  } finally {
    if (!writing) __finishRequest(entry, conn);
  }
}

function __finishRequest(entry, conn) {
  conn.request = null;
  entry.active.delete(conn);
  if (entry.active.size === 0 && entry.stopped) entry.resolveFinished();
}

// Lumen.upgradeWebSocket(request[, { protocol, headers }]) — hand a Lumen.serve connection over
// to the WebSocket machinery (RFC 6455 server handshake; see op_ws_upgrade in websocket.rs).
//
// Returns `null` when the request is not a WebSocket upgrade (no `Upgrade: websocket` /
// `Sec-WebSocket-Key`), else a low-level handle:
//   { send(data) -> bool, close(code?, reason?), remoteAddress,
//     onmessage: (data, isBinary) => {},        // assign; data is string | Uint8Array
//     onclose: (code, reason, wasClean) => {} } // fires once, including on socket errors
// After a successful upgrade the serve handler's return value is ignored (the 101 already went
// out); the request cannot be responded to or upgraded twice.
function upgradeWebSocket(request, options = {}) {
  const conn = serverConnections.get(request);
  if (!conn) {
    throw new TypeError("upgradeWebSocket: the request was not delivered by Lumen.serve");
  }
  if (conn.upgraded) throw new Error("upgradeWebSocket: connection already upgraded");
  const upgrade = request.headers.get("upgrade");
  const key = request.headers.get("sec-websocket-key");
  if (!upgrade || upgrade.toLowerCase() !== "websocket" || !key || key !== conn.key ||
      request.url !== conn.url || request.method !== conn.method) return null;

  // Extra response headers: Headers | plain object | [name, value] pairs.
  const pairs = [];
  const extra = options.headers;
  if (extra) {
    if (typeof extra._pairs === "function") pairs.push(...extra._pairs());
    else if (Array.isArray(extra)) for (const [n, v] of extra) pairs.push([String(n), String(v)]);
    else for (const n of Object.keys(extra)) pairs.push([n, String(extra[n])]);
  }

  const handle = {
    remoteAddress: conn.remoteAddress,
    onmessage: null,
    onclose: null,
  };
  let closed = false;
  const fireClose = (code, reason, wasClean) => {
    if (closed) return;
    closed = true;
    if (typeof handle.onclose === "function") handle.onclose(code, reason, wasClean);
  };
  const id = __ws.upgrade(conn.connId, key, String(options.protocol || ""), pairs, (kind, a, b) => {
    if (kind === "text" || kind === "binary") {
      if (typeof handle.onmessage === "function") handle.onmessage(a, kind === "binary");
    } else if (kind === "close") {
      fireClose(a, b, true);
    } else if (kind === "fail") {
      fireClose(a, String(b), false);
    } else if (kind === "io") {
      fireClose(1006, String(a), false);
    }
  });
  conn.upgraded = true;
  __http_server.detach(conn.connId);
  handle.send = (data) => (closed ? false : __ws.send(id, data));
  handle.terminate = () => { if (!closed) __ws.terminate(id); };
  handle.close = (code, reason) => {
    __ws.close(id, code === undefined ? 1000 : code, reason === undefined ? "" : reason);
  };
  return handle;
}

function serve(a, b) {
  let handler;
  let options;
  let handlerFromObject = false;
  if (typeof a === "function") {
    handler = a;
    options = b && typeof b === "object" ? b : {};
  } else if (a && typeof a === "object" && typeof b === "function") {
    handler = b;
    options = a;
  } else if (a && typeof a === "object" && typeof a.fetch === "function") {
    handler = a.fetch.bind(a);
    options = a;
    handlerFromObject = true;
  } else {
    throw new TypeError("Lumen.serve requires a handler function or an object with a fetch() method");
  }

  const hostname = typeof options.hostname === "string" ? options.hostname : "0.0.0.0";
  const port = typeof options.port === "number" ? options.port : 8000;
  const onListen = typeof options.onListen === "function" ? options.onListen : null;
  // See the header comment: skip onError when the handler was pulled off the object itself.
  const onError = !handlerFromObject && typeof options.onError === "function" ? options.onError : null;

  const [serverId, boundPort] = __http_server.listen(hostname, port, __dispatch, handler);

  let resolveFinished;
  const finished = new Promise((resolve) => {
    resolveFinished = resolve;
  });
  const entry = { handler, onError, resolveFinished, active: new Set(), stopped: false,
    onInvalidHeader: options[Symbol.for("lumen.http.invalidHeader")] };
  __servers.set(serverId, entry);

  const shutdown = () => {
    __http_server.close(serverId);
    return finished;
  };

  // WinterCG AbortSignal: aborting the signal shuts the server down.
  const signal = options.signal;
  if (signal && typeof signal.addEventListener === "function") {
    if (signal.aborted) shutdown();
    else signal.addEventListener("abort", shutdown, { once: true });
  }

  if (onListen) onListen({ hostname, port: boundPort });

  return {
    hostname,
    port: boundPort,
    get pendingRequests() { return entry.active.size; },
    [Symbol.for("lumen.http.requestPeer")](request) {
      const conn = serverConnections.get(request);
      // Upgrade-capable clones share conn, but only the original live request has a peer.
      if (!conn || conn.request !== request) return null;
      const address = conn.remoteAddress;
      return { address, port: conn.remotePort, family: address.includes(":") ? "IPv6" : "IPv4" };
    },
    finished,
    shutdown,
    closeAllConnections() {
      __http_server.closeConnections(serverId);
      const closed = [...entry.active];
      entry.active.clear();
      for (const conn of closed) {
        __abortRequest(conn);
        conn.request = null;
      }
      if (entry.stopped) entry.resolveFinished();
    },
    ref() { __http_server.setRef(serverId, true); },
    unref() { __http_server.setRef(serverId, false); },
  };
}

if (typeof globalThis.Lumen === "undefined") globalThis.Lumen = {};
Object.defineProperty(globalThis.Lumen, "serve", {
  value: serve,
  writable: true,
  configurable: true,
  enumerable: true,
});
Object.defineProperty(globalThis.Lumen, "upgradeWebSocket", {
  value: upgradeWebSocket,
  writable: true,
  configurable: true,
  enumerable: true,
});
Object.defineProperty(globalThis.Lumen, "version", {
  value: __http_server.version(),
  writable: false,
  configurable: true,
  enumerable: true,
});
