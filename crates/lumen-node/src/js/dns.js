// node:dns — real name resolution over the `__dns` ops (system resolver for lookup,
// DNS-over-UDP for the record-type queries). Record types the UDP resolver backs (A/AAAA/CNAME/
// NS/MX/TXT/PTR) resolve for real; the ones it can't answer (SRV/SOA/NAPTR/CAA/TLSA/ANY,
// lookupService) fail at *call* time with a Node-shaped `ENOTIMP` error rather than throwing on
// require or inventing records. `Resolver`, `getServers`/`setServers`, and the error-code
// constants mirror Node's shape; `dns.promises` is the same object as `require('dns/promises')`.

{
  // Error-code constants (name → the `E…` string Node uses; identical on `dns` and `dns.promises`).
  const ERROR_CODES = {
    NODATA: "ENODATA", FORMERR: "EFORMERR", SERVFAIL: "ESERVFAIL", NOTFOUND: "ENOTFOUND",
    NOTIMP: "ENOTIMP", REFUSED: "EREFUSED", BADQUERY: "EBADQUERY", BADNAME: "EBADNAME",
    BADFAMILY: "EBADFAMILY", BADRESP: "EBADRESP", CONNREFUSED: "ECONNREFUSED", TIMEOUT: "ETIMEOUT",
    EOF: "EOF", FILE: "EFILE", NOMEM: "ENOMEM", DESTRUCTION: "EDESTRUCTION", BADSTR: "EBADSTR",
    BADFLAGS: "EBADFLAGS", NONAME: "ENONAME", BADHINTS: "EBADHINTS",
    NOTINITIALIZED: "ENOTINITIALIZED", LOADIPHLPAPI: "ELOADIPHLPAPI",
    ADDRGETNETWORKPARAMS: "EADDRGETNETWORKPARAMS", CANCELLED: "ECANCELLED",
  };
  // Numeric `getaddrinfo` hint flags (only on `dns`, not `dns.promises`, matching Node).
  const LOOKUP_FLAGS = { ADDRCONFIG: 1024, ALL: 256, V4MAPPED: 2048 };

  // Record types the DNS-over-UDP op actually answers. Everything else is unbacked → ENOTIMP.
  const BACKED = new Set(["A", "AAAA", "CNAME", "NS", "MX", "TXT", "PTR"]);
  // Record-type resolvers, and the `rrtype` each queries.
  const RESOLVERS = {
    resolve4: "A", resolve6: "AAAA", resolveCname: "CNAME", resolveNs: "NS", resolveMx: "MX",
    resolveTxt: "TXT", resolvePtr: "PTR", resolveSoa: "SOA", resolveSrv: "SRV",
    resolveNaptr: "NAPTR", resolveCaa: "CAA", resolveTlsa: "TLSA", resolveAny: "ANY",
  };

  const RESOLVER_METHODS = ["resolve", "reverse", ...Object.keys(RESOLVERS)];
  const common = "lookup lookupService getServers setServers setDefaultResultOrder getDefaultResultOrder Resolver " +
    RESOLVER_METHODS.join(" ") + " " + Object.keys(ERROR_CODES).join(" ");
  const isInteger = Number.isInteger;
  const bind = Function.prototype.call.bind(Function.prototype.bind);
  // Capture the system configuration at startup, as for the eager default resolver.
  let initialServers = __dns.getServers();
  let promisesModule;
  __deferBuiltin("dns/promises", common, () => {
    __loadBuiltin("dns");
    return promisesModule;
  });
  __deferBuiltin("dns", common + " ADDRCONFIG ALL V4MAPPED promises", () => {
  // A Node-shaped DNS error for a query type we have no backing for. Carries the `code`/`syscall`/
  // `hostname` fields Node code branches on, and only surfaces when the resolver is *called*.
  function notImplError(syscall, hostname) {
    const err = new Error(`${syscall} ENOTIMP${hostname != null ? ` ${hostname}` : ""}`);
    err.code = "ENOTIMP";
    err.syscall = syscall;
    if (hostname != null) err.hostname = String(hostname);
    return err;
  }

  function invalidArg(code, message) {
    const err = new TypeError(message);
    err.code = code;
    return err;
  }

  function validateCallback(callback) {
    if (typeof callback === "function") return;
    throw invalidArg(
      "ERR_INVALID_ARG_TYPE",
      `The "callback" argument must be of type function. Received ${callback == null ? callback : `type ${typeof callback}`}`,
    );
  }

  // The c-ares-style syscall name for a record type ("SRV" → "querySrv").
  const syscallFor = (rrtype) => "query" + rrtype[0] + rrtype.slice(1).toLowerCase();

  // Add the fields Node attaches to a failed query.
  function describeError(err, syscall, hostname) {
    err.syscall = syscall;
    if (hostname !== "") err.hostname = String(hostname);
    if (err.code === "ENODATA" || err.code === "ENOTFOUND") {
      err.message = `${syscall} ${err.code} ${hostname}`.trimEnd();
    }
    return err;
  }

  // Dispatch a record-type query: real for the backed types, deferred ENOTIMP for the rest.
  function rawResolve(hostname, rrtype, callback, resolver) {
    validateCallback(callback);
    const type = String(rrtype).toUpperCase();
    if (!BACKED.has(type)) {
      queueMicrotask(() => callback(notImplError(syscallFor(type), hostname)));
      return;
    }
    __dns.resolve(
      String(hostname),
      type,
      (records) => callback(null, records),
      (err) => callback(describeError(err, syscallFor(type), hostname)),
      resolver._timeout, resolver._tries, ...resolver._servers,
    );
  }

  // ---- lookup (system resolver / getaddrinfo) ----

  function normalizeLookupOptions(options) {
    if (typeof options === "number") return { family: options };
    return options || {};
  }

  function lookup(hostname, options, callback) {
    if (typeof options === "function") {
      callback = options;
      options = {};
    }
    validateCallback(callback);
    if (!hostname) {
      throw invalidArg(
        "ERR_INVALID_ARG_VALUE",
        `The argument 'hostname' must be a non-empty string. Received ${hostname === "" ? "''" : String(hostname)}`,
      );
    }
    options = normalizeLookupOptions(options);
    const family = options.family === 6 ? 6 : options.family === 4 ? 4 : 0;
    __dns.lookup(
      String(hostname),
      family,
      (list) => {
        if (options.all) return callback(null, list);
        const first = list[0];
        callback(null, first.address, first.family);
      },
      (err) => callback(err),
    );
  }

  // getnameinfo (reverse of a socket address to host + service) has no backing op → ENOTIMP.
  function lookupService(address, port, callback) {
    queueMicrotask(() => callback(notImplError("getnameinfo", address)));
  }

  // ---- reverse (PTR over in-addr.arpa / ip6.arpa) ----

  function reverseImpl(ip, callback, resolver) {
    let name;
    if (String(ip).includes(":")) {
      const full = expandIPv6(ip); // IPv6 → nibble-reversed ip6.arpa.
      name = full.split("").reverse().join(".") + ".ip6.arpa";
    } else {
      name = String(ip).split(".").reverse().join(".") + ".in-addr.arpa";
    }
    __dns.resolve(
      name,
      "PTR",
      (records) => callback(null, records),
      (err) => callback(describeError(err, "getHostByAddr", ip)),
      resolver._timeout, resolver._tries, ...resolver._servers,
    );
  }

  // Expand an IPv6 address to its 32 hex nibbles (no colons), for the reverse-PTR name.
  function expandIPv6(ip) {
    const [head, tail = ""] = ip.split("::");
    const h = head ? head.split(":") : [];
    const t = tail ? tail.split(":") : [];
    const missing = 8 - h.length - t.length;
    const groups = [...h, ...Array(missing).fill("0"), ...t];
    return groups.map((g) => g.padStart(4, "0")).join("");
  }

  // ---- default-result-order flag (shared by dns and dns.promises) ----

  let resultOrder = "verbatim";
  const setDefaultResultOrder = (order) => {
    resultOrder = order;
  };
  const getDefaultResultOrder = () => resultOrder;

  // ---- Resolver (an independent server list + the resolve* methods) ----
  class Resolver {
    constructor(options) {
      this._servers = initialServers ?? __dns.getServers();
      this._timeout = options?.timeout ?? -1;
      this._tries = options?.tries ?? 1;
      if (!isInteger(this._timeout) || this._timeout < -1 || this._timeout > 2147483647)
        throw new RangeError("Invalid DNS timeout");
      if (!isInteger(this._tries) || this._tries < 1 || this._tries > 2147483647)
        throw new RangeError("Invalid DNS tries");
    }
    getServers() {
      return this._servers.slice();
    }
    setServers(servers) {
      if (!Array.isArray(servers)) {
        throw new TypeError('The "servers" argument must be an instance of Array');
      }
      const copy = servers.slice();
      for (const server of copy) {
        if (typeof server !== "string" || !__dns.validServer(server))
          throw invalidArg("ERR_INVALID_IP_ADDRESS", "Invalid DNS server address: " + String(server));
      }
      this._servers = copy;
    }
    setLocalAddress() {}
    cancel() {}
    resolve(hostname, rrtype, callback) {
      if (typeof rrtype === "function") {
        callback = rrtype;
        rrtype = "A";
      }
      rawResolve(hostname, rrtype, callback, this);
    }
    reverse(ip, callback) {
      validateCallback(callback);
      reverseImpl(ip, callback, this);
    }
  }
  // The first two methods are implemented directly on the class.
  for (let i = 2; i < RESOLVER_METHODS.length; i++) {
    const method = RESOLVER_METHODS[i];
    const rrtype = RESOLVERS[method];
    Resolver.prototype[method] = function (hostname, options, callback) {
      if (arguments.length < 3) callback = options;
      rawResolve(hostname, rrtype, callback, this);
    };
  }

  // Top-level functions are bound to a shared default Resolver, as in Node.
  const defaultResolver = new Resolver();
  initialServers = undefined;
  const bound = {};
  for (let i = 0; i < RESOLVER_METHODS.length; i++) {
    const m = RESOLVER_METHODS[i];
    bound[m] = bind(defaultResolver[m], defaultResolver);
  }
  const getServers = () => defaultResolver.getServers();
  const setServers = (servers) => defaultResolver.setServers(servers);

  // ---- promises mirror ----

  const promisify = (fn) => (...args) =>
    new Promise((res, rej) =>
      fn(...args, (err, ...vals) => (err ? rej(err) : res(vals.length > 1 ? vals : vals[0]))));

  const lookupPromise = (hostname, options) => {
    const opts = normalizeLookupOptions(options);
    return new Promise((res, rej) =>
      lookup(hostname, opts, (err, address, family) =>
        err ? rej(err) : res(opts.all ? address : { address, family })));
  };

  // Promise-returning Resolver: wraps a callback Resolver so its own server list is independent.
  class PromiseResolver {
    constructor(options) {
      this._resolver = new Resolver(options);
    }
    getServers() {
      return this._resolver.getServers();
    }
    setServers(servers) {
      return this._resolver.setServers(servers);
    }
    setLocalAddress(...args) {
      return this._resolver.setLocalAddress(...args);
    }
    cancel() {
      return this._resolver.cancel();
    }
  }
  for (let i = 0; i < RESOLVER_METHODS.length; i++) {
    const m = RESOLVER_METHODS[i];
    PromiseResolver.prototype[m] = function (...args) {
      return promisify(this._resolver[m].bind(this._resolver))(...args);
    };
  }

  // ---- assemble dns and dns.promises ----

  const dns = {
    lookup,
    lookupService,
    getServers,
    setServers,
    setDefaultResultOrder,
    getDefaultResultOrder,
    Resolver,
    ...bound,
    ...LOOKUP_FLAGS,
    ...ERROR_CODES,
  };

  const promises = {
    lookup: lookupPromise,
    lookupService: promisify(lookupService),
    getServers,
    setServers,
    setDefaultResultOrder,
    getDefaultResultOrder,
    Resolver: PromiseResolver,
    ...ERROR_CODES,
  };
  for (let i = 0; i < RESOLVER_METHODS.length; i++) {
    const m = RESOLVER_METHODS[i];
    promises[m] = promisify(bound[m]);
  }

  dns.promises = promises;

  promisesModule = promises;
  return dns;
  });
}
