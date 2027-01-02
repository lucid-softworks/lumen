// node:tls client sockets over the native verified lumen-tls session registry. Server-side TLS
// remains on the fallback module until certificate/key contexts are wired into the backend.
{
  const base = __builtins.get("tls");
  const { Duplex } = __builtins.get("stream");
  const EventEmitter = __builtins.get("events");

  function TLSSocket(socket, options = {}) {
    const wrappedSocket = socket && typeof socket === "object" && typeof socket.write === "function" ? socket : null;
    Duplex.call(this, {});
    transportWritableStates.add(this._writableState);
    this._id = null;
    this.connecting = false;
    this.pending = true;
    this.destroyed = false;
    this.encrypted = true;
    this.authorized = false;
    this.authorizationError = null;
    this.alpnProtocol = false;
    this.servername = undefined;
    this.remoteAddress = undefined;
    this.remotePort = undefined;
    this.localAddress = undefined;
    this.localPort = undefined;
    this.bytesRead = 0;
    this.bytesWritten = 0;
    this._protocol = null;
    this._cipher = null;
    this._closeEmitted = false;
    this._sawEof = false;
    this._serverSide = false;
    // Keep writes in the Duplex queue until there is a native session.
    const state = this._writableState;
    state.deferWriteDispatch = true;
    const dispatch = state.dispatch;
    state.dispatch = () => {
      if (this.connecting) this._resumeWrite = dispatch;
      else dispatch();
    };
    if (wrappedSocket) this._upgrade(wrappedSocket, options);
  }
  defineMethods(TLSSocket, class extends Duplex {
    _connect(options, callback) {
      const port = Number(options.port === undefined ? 443 : options.port);
      if (!Number.isInteger(port) || port < 0 || port > 65535) throw new RangeError(`Invalid TLS port ${options.port}`);
      const host = String(options.host || "localhost");
      const servername = String(options.servername || host);
      this._rejectUnauthorized = options.rejectUnauthorized !== false;
      this.servername = servername;
      if (callback) this.once("secureConnect", callback);
      this.connecting = true;
      const alpn = (options.ALPNProtocols || []).map(value => Buffer.isBuffer(value) ? value.toString() : String(value)).join(",");
      new Promise((resolve, reject) => __tls.connect(host, port, servername, alpn, options.rejectUnauthorized !== false, (...descriptor) => resolve(descriptor), reject)).then(
        descriptor => {
          if (this.destroyed) { __tls.close(descriptor[0]); return; }
          this._adopt(descriptor);
          this.emit("connect");
          this.emit("secureConnect");
          this.emit("ready");
        },
        error => this._handshakeFailed(error),
      );
      return this;
    }

    _upgrade(socket, options, callback) {
      if (!socket || socket._id === null || !socket._deferRead) throw new Error("TLS socket upgrade requires a paused net.Socket");
      const id = socket._id, servername = String(options.servername || options.host || "localhost");
      const alpn = (options.ALPNProtocols || []).map(value => Buffer.isBuffer(value) ? value.toString() : String(value)).join(",");
      if (callback) this.once("secureConnect", callback);
      socket._id = null; socket.destroyed = true; socket.readable = false; socket.writable = false;
      this.connecting = true; this.servername = servername; this._rejectUnauthorized = options.rejectUnauthorized !== false;
      new Promise((resolve, reject) => __tls.upgrade(id, servername, alpn, options.rejectUnauthorized !== false, (...descriptor) => resolve(descriptor), reject)).then(
        descriptor => { if (this.destroyed) { __tls.close(descriptor[0]); return; } this._adopt(descriptor); this.emit("connect"); this.emit("secureConnect"); this.emit("ready"); },
        error => this._handshakeFailed(error),
      );
      return this;
    }

    _handshakeFailed(error) {
      if (this.destroyed) return;
      if (/unexpected eof|connection reset|TLS handshake failed \(SSL error 5/i.test(error.message)) {
        error.code = "ECONNRESET";
        this.push(null);
      }
      this.destroy(error);
    }

    _adopt(descriptor, serverSide = false) {
      this._id = descriptor[0];
      this.localAddress = descriptor[1];
      this.localPort = descriptor[2];
      this.remoteAddress = descriptor[3];
      this.remotePort = descriptor[4];
      this._protocol = descriptor[5];
      this._cipher = descriptor[6];
      this.alpnProtocol = descriptor[7] || false;
      this.connecting = false;
      this.pending = false;
      this.authorized = this._rejectUnauthorized !== false;
      this.authorizationError = this.authorized ? null : "UNABLE_TO_VERIFY_LEAF_SIGNATURE";
      this._serverSide = serverSide;
      this._pump();
      if (this._resumeWrite) {
        queueMicrotask(this._resumeWrite);
        this._resumeWrite = null;
      }
    }

    async _pump() {
      try {
        while (this._id !== null) {
          const chunk = await new Promise((resolve, reject) => __tls.read(this._id, resolve, reject));
          if (chunk === null || this._id === null) {
            this._sawEof = true;
            this.push(null);
            this._finishClose();
            return;
          }
          const bytes = Buffer.from(chunk);
          this.bytesRead += bytes.length;
          this.push(bytes);
        }
      } catch (error) { this.destroy(error); }
    }

    _write(chunk, encoding, callback) {
      if (this._id === null) { callback(new Error("TLS socket is not connected")); return; }
      const bytes = chunk instanceof Uint8Array ? chunk : Buffer.from(String(chunk), encoding || "utf8");
      __tls.write(this._id, bytes, length => { this.bytesWritten += length; callback(); }, callback);
    }

    _final(callback) {
      callback();
      if (this._serverSide) this._finishClose();
    }

    destroy(error) {
      if (this.destroyed) return this;
      this.destroyed = true;
      const canceled = [];
      if (this.connecting) {
        const state = this._writableState;
        if (state.active) canceled.push(state.active);
        for (const entry of state.pending.slice(state.pendingIndex)) canceled.push(entry);
        for (const entry of state.corkBuffer) canceled.push(entry);
        state.active = this._resumeWrite = null;
        state.pending = [];
        state.corkBuffer = [];
        state.pendingIndex = state.corked = state.length = 0;
        state.needDrain = false;
      }
      this.connecting = false;
      const id = this._id;
      this._id = null;
      if (id !== null) __tls.close(id);
      this.readable = false;
      this.writable = false;
      if (!this._closeEmitted) {
        this._closeEmitted = true;
        queueMicrotask(() => {
          if (error) this.emit("error", error);
          if (canceled.length) {
            const reason = new Error("TLS write canceled");
            reason.code = "ECANCELED";
            for (const entry of canceled) if (entry.cb) entry.cb(reason);
          }
          this.emit("close", !!error);
        });
      }
      return this;
    }

    _finishClose() {
      if (this._closeEmitted) return;
      const id = this._id;
      this._id = null;
      if (id !== null) __tls.close(id);
      this._closeEmitted = true;
      queueMicrotask(() => this.emit("close", false));
    }

    address() {
      return this._id === null ? {} : { address: this.localAddress, port: this.localPort, family: this.localAddress && this.localAddress.includes(":") ? "IPv6" : "IPv4" };
    }
    getProtocol() { return this._protocol; }
    getCipher() { return this._cipher ? { name: this._cipher, standardName: this._cipher, version: this._protocol } : null; }
    getPeerCertificate() { return {}; }
    getCertificate() { return {}; }
    getFinished() { return undefined; }
    getPeerFinished() { return undefined; }
    getTLSTicket() {
      const ticket = this._id === null ? undefined : __tls.ticket(this._id);
      return ticket && Buffer.from(ticket);
    }
    getSession() { return undefined; }
    isSessionReused() { return false; }
    renegotiate(_options, callback) { const error = new Error("TLS renegotiation is not supported"); if (callback) queueMicrotask(() => callback(error)); return false; }
    setServername(name) { this.servername = String(name); }
    setMaxSendFragment() { return false; }
    disableRenegotiation() {}
    ref() { return this; }
    unref() { return this; }
  });

  function normalizeConnectArgs(args) {
    let options = {}, callback;
    if (args[0] && typeof args[0] === "object") {
      options = { ...args[0] };
      callback = typeof args[1] === "function" ? args[1] : undefined;
    } else {
      options.port = args[0];
      if (typeof args[1] === "string") options.host = args[1];
      else if (args[1] && typeof args[1] === "object") Object.assign(options, args[1]);
      callback = args.find(value => typeof value === "function");
    }
    return [options, callback];
  }

  function connect(...args) {
    const [options, callback] = normalizeConnectArgs(args);
    return options.socket ? new TLSSocket()._upgrade(options.socket, options, callback) : new TLSSocket()._connect(options, callback);
  }

  function SecureContext(options = {}) {
    if (!(this instanceof SecureContext)) return new SecureContext(options);
    this.context = { ...options };
  }
  function createSecureContext(options) { return new SecureContext(options); }

  // Ticket state is private to the server that was constructed. A copy or an heir has none.
  const { WeakMap, WeakMapPrototypeGet, WeakMapPrototypeSet } = primordials;
  const ticketStates = new WeakMap();
  function ticketState(server) {
    const state = WeakMapPrototypeGet(ticketStates, server);
    if (state === undefined) throw new TypeError("Receiver must be a tls.Server");
    return state;
  }

  function Server(options, listener) {
    if (!(this instanceof Server)) return new Server(options, listener);
    EventEmitter.init.call(this);
    WeakMapPrototypeSet(ticketStates, this, { keys: undefined, custom: false });
    if (typeof options === "function") { listener = options; options = {}; }
    this.options = options || {};
    if (this.options.ticketKeys != null) this.setTicketKeys(this.options.ticketKeys);
    this._id = null;
    this._address = null;
    this.listening = false;
    this._connections = new Set();
    if (listener) this.on("secureConnection", listener);
  }
  defineMethods(Server, class extends EventEmitter {
    getTicketKeys() {
      const state = ticketState(this);
      state.keys ??= __builtins.get("crypto").randomBytes(48);
      return Buffer.from(state.keys);
    }
    setTicketKeys(keys) {
      if (!Buffer.isBuffer(keys)) throw Object.assign(new TypeError("Ticket keys must be a Buffer"), { code: "ERR_INVALID_ARG_TYPE" });
      if (keys.length !== 48) throw new RangeError("Ticket keys must be 48 bytes");
      if (this.listening) throw new Error("Live TLS ticket key rotation is unsupported");
      const state = ticketState(this);
      state.keys = Buffer.from(keys);
      state.custom = true;
    }
    listen(...args) {
      // Native accepts currently create independent SSL contexts.
      if (ticketState(this).custom) throw new Error("Custom TLS ticket keys are unsupported by the native listener");
      let port = 0, host = "0.0.0.0", callback;
      if (args[0] && typeof args[0] === "object") {
        port = Number(args[0].port || 0);
        host = String(args[0].host || host);
        callback = typeof args[1] === "function" ? args[1] : undefined;
      } else {
        port = Number(args[0] || 0);
        if (typeof args[1] === "string") host = args[1];
        callback = args.find(value => typeof value === "function");
      }
      if (callback) this.once("listening", callback);
      const context = this.options.secureContext && this.options.secureContext.context || this.options;
      const cert = Array.isArray(context.cert) ? context.cert[0] : context.cert;
      const key = Array.isArray(context.key) ? context.key[0] : context.key;
      if (cert == null || key == null) throw new TypeError("tls.createServer requires cert and key options");
      const alpn = (context.ALPNProtocols || []).map(value => Buffer.isBuffer(value) ? value.toString() : String(value)).join(",");
      const info = __tls.listen(host, port, Buffer.from(cert), Buffer.from(key), alpn);
      this._id = info.serverId;
      this._address = { address: info.address, port: info.port, family: info.address.includes(":") ? "IPv6" : "IPv4" };
      this.listening = true;
      queueMicrotask(() => this.emit("listening"));
      this._acceptLoop();
      return this;
    }
    async _acceptLoop() {
      while (this._id !== null) {
        try {
          const descriptor = await new Promise((resolve, reject) => __tls.accept(this._id, (...values) => resolve(values.length ? values : null), reject));
          if (!descriptor || this._id === null) return;
          const socket = new TLSSocket();
          socket._adopt(descriptor, true);
          this._connections.add(socket);
          socket.once("close", () => this._connections.delete(socket));
          this.emit("secureConnection", socket);
        } catch (error) {
          if (this._id !== null) this.emit("tlsClientError", error);
        }
      }
    }
    address() { return this._address; }
    close(callback) {
      if (callback) this.once("close", callback);
      const id = this._id;
      this._id = null;
      this.listening = false;
      if (id !== null) __tls.closeServer(id);
      queueMicrotask(() => this.emit("close"));
      return this;
    }
    getConnections(callback) { queueMicrotask(() => callback(null, this._connections.size)); return this; }
    ref() { return this; }
    unref() { return this; }
  });
  function createServer(options, listener) { return new Server(options, listener); }

  __builtins.set("tls", { ...base, connect, TLSSocket, Server, createServer, SecureContext, createSecureContext });
}
