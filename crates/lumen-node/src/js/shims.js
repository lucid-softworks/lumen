// Small node: builtins the Express stack pulls in. Each is the practical subset its consumers
// use, not a full implementation; gaps throw clearly rather than silently misbehaving.

// ---- node:perf_hooks --------------------------------------------------------------------------
// The web `performance` global, extended with a real mark/measure entry buffer that dispatches to
// PerformanceObserver. lumen's global `performance` has now()/timeOrigin but no user-timing API, so
// we add mark/measure/getEntries here and wire them to observers — marks and measures are real.
// The observer machinery for entry types lumen cannot produce (gc, http, resource…) simply never
// fires, which is the honest behavior for a runtime that emits no such entries.
{
  const perf = globalThis.performance;
  const readMetrics = process[Symbol.for("lumen.loopMetrics")];
  delete process[Symbol.for("lumen.loopMetrics")];
  Object.defineProperty(perf, "nodeTiming", { value: {
    get uvMetricsInfo() {
      const [loopCount, events, eventsWaiting] = readMetrics();
      return { loopCount, events, eventsWaiting };
    },
  }});
  const now = () => perf.now();

  const buffer = []; // all recorded PerformanceEntry objects
  const observers = new Set(); // live PerformanceObserver instances

  class PerformanceEntry {
    constructor(name, entryType, startTime, duration) {
      this.name = name;
      this.entryType = entryType;
      this.startTime = startTime;
      this.duration = duration;
    }
    toJSON() {
      return { name: this.name, entryType: this.entryType, startTime: this.startTime, duration: this.duration };
    }
  }
  class PerformanceMark extends PerformanceEntry {
    constructor(name, options) {
      super(name, "mark", options && options.startTime !== undefined ? options.startTime : now(), 0);
      this.detail = (options && options.detail) ?? null;
    }
  }
  class PerformanceMeasure extends PerformanceEntry {
    constructor(name, startTime, duration, detail) {
      super(name, "measure", startTime, duration);
      this.detail = detail ?? null;
    }
  }
  class PerformanceResourceTiming extends PerformanceEntry {
    constructor(name, startTime, duration) {
      super(name, "resource", startTime ?? 0, duration ?? 0);
    }
  }

  function missingArgument(name) {
    const error = new TypeError(`The "${name}" argument must be specified`);
    error.code = "ERR_MISSING_ARGS";
    return error;
  }

  class PerformanceObserverEntryList {
    constructor(entries) { this._entries = entries; }
    getEntries() { return this._entries.slice(); }
    getEntriesByName(name, type = undefined) {
      if (arguments.length === 0) throw missingArgument("name");
      name = `${name}`;
      return this._entries.filter((e) => e.name === name && (type == null || e.entryType === type));
    }
    getEntriesByType(type) {
      if (arguments.length === 0) throw missingArgument("type");
      type = `${type}`;
      return this._entries.filter((e) => e.entryType === type);
    }
  }

  class PerformanceObserver {
    constructor(callback) {
      this._callback = callback;
      this._types = new Set();
      this._pending = [];
    }
    observe(options = {}) {
      const types = options.entryTypes || (options.type ? [options.type] : []);
      for (const t of types) this._types.add(t);
      observers.add(this);
      if (options.buffered) {
        const matching = buffer.filter((e) => this._types.has(e.entryType));
        if (matching.length) {
          this._pending.push(...matching);
          queueMicrotask(() => this._flush());
        }
      }
    }
    disconnect() {
      observers.delete(this);
      this._types.clear();
      this._pending = [];
    }
    takeRecords() {
      const records = this._pending;
      this._pending = [];
      return records;
    }
    _deliver(entry) {
      this._pending.push(entry);
      queueMicrotask(() => this._flush());
    }
    _flush() {
      if (this._pending.length === 0) return;
      const list = new PerformanceObserverEntryList(this._pending);
      this._pending = [];
      this._callback(list, this);
    }
  }
  PerformanceObserver.supportedEntryTypes = ["mark", "measure", "resource"];

  function record(entry) {
    buffer.push(entry);
    for (const obs of observers) {
      if (obs._types.has(entry.entryType)) obs._deliver(entry);
    }
    return entry;
  }

  // Augment the global `performance` with the user-timing API if it isn't already present.
  if (typeof perf.mark !== "function") {
    perf.mark = function mark(name, options) {
      return record(new PerformanceMark(name, options));
    };
    perf.measure = function measure(name, startOrOptions, endMark) {
      let start, end;
      if (startOrOptions && typeof startOrOptions === "object") {
        start = resolveMark(startOrOptions.start);
        end = startOrOptions.end !== undefined ? resolveMark(startOrOptions.end) : now();
        if (startOrOptions.duration !== undefined && startOrOptions.start !== undefined) {
          end = start + startOrOptions.duration;
        }
        return record(new PerformanceMeasure(name, start, end - start, startOrOptions.detail));
      }
      start = startOrOptions !== undefined ? resolveMark(startOrOptions) : 0;
      end = endMark !== undefined ? resolveMark(endMark) : now();
      return record(new PerformanceMeasure(name, start, end - start));
    };
    perf.clearMarks = function clearMarks(name) {
      for (let i = buffer.length - 1; i >= 0; i--) {
        if (buffer[i].entryType === "mark" && (name === undefined || buffer[i].name === name)) buffer.splice(i, 1);
      }
    };
    perf.clearMeasures = function clearMeasures(name) {
      for (let i = buffer.length - 1; i >= 0; i--) {
        if (buffer[i].entryType === "measure" && (name === undefined || buffer[i].name === name)) buffer.splice(i, 1);
      }
    };
    perf.getEntries = () => buffer.slice();
    perf.getEntriesByName = function getEntriesByName(name, type = undefined) {
      if (arguments.length === 0) throw missingArgument("name");
      name = `${name}`;
      if (type !== undefined) type = `${type}`;
      return buffer.filter((e) => e.name === name && (type === undefined || e.entryType === type));
    };
    perf.getEntriesByType = function getEntriesByType(type) {
      if (arguments.length === 0) throw missingArgument("type");
      type = `${type}`;
      return buffer.filter((e) => e.entryType === type);
    };
    perf.clearResourceTimings = () => {
      for (let i = buffer.length - 1; i >= 0; i--) if (buffer[i].entryType === "resource") buffer.splice(i, 1);
    };
  }

  function resolveMark(nameOrTime) {
    if (typeof nameOrTime === "number") return nameOrTime;
    for (let i = buffer.length - 1; i >= 0; i--) {
      if (buffer[i].entryType === "mark" && buffer[i].name === nameOrTime) return buffer[i].startTime;
    }
    throw new Error(`The "${nameOrTime}" performance mark has not been set`);
  }

  // A simple, real recordable histogram (used by monitorEventLoopDelay and createHistogram).
  function makeHistogram(capacity = Infinity) {
    let samples = [];
    let count = 0, min = Infinity, max = -Infinity, mean = 0, m2 = 0;
    return {
      // Keep lifetime statistics online. For continuous monitoring only,
      // bound the sample window used for percentile queries.
      record(value) {
        const n = Number(value);
        samples[count % capacity] = n;
        count++;
        min = Math.min(min, n);
        max = Math.max(max, n);
        const delta = n - mean;
        mean += delta / count;
        m2 += delta * (n - mean);
      },
      recordDelta() {},
      enable() { return true; },
      disable() { return true; },
      reset() {
        samples = [];
        count = mean = m2 = 0;
        min = Infinity;
        max = -Infinity;
      },
      get count() { return count; },
      get min() { return count ? min : 0; },
      get max() { return count ? max : 0; },
      get mean() { return mean; },
      get stddev() { return count ? Math.sqrt(m2 / count) : 0; },
      get exceeds() { return 0; },
      percentile(p) {
        if (samples.length === 0) return 0;
        const sorted = samples.slice().sort((a, b) => a - b);
        const idx = Math.min(sorted.length - 1, Math.ceil((p / 100) * sorted.length) - 1);
        return sorted[Math.max(0, idx)];
      },
      get percentiles() { return new Map(); },
    };
  }

  // The V8 perf-milestone constants Node exposes. lumen isn't V8, so these are the documented
  // enum values (their numeric identity is what code compares against), with no live milestones.
  const constants = {
    NODE_PERFORMANCE_GC_MAJOR: 4,
    NODE_PERFORMANCE_GC_MINOR: 1,
    NODE_PERFORMANCE_GC_INCREMENTAL: 8,
    NODE_PERFORMANCE_GC_WEAKCB: 16,
    NODE_PERFORMANCE_GC_FLAGS_NO: 0,
    NODE_PERFORMANCE_GC_FLAGS_CONSTRUCT_RETAINED: 2,
    NODE_PERFORMANCE_GC_FLAGS_FORCED: 4,
    NODE_PERFORMANCE_GC_FLAGS_SYNCHRONOUS_PHANTOM_PROCESSING: 8,
    NODE_PERFORMANCE_GC_FLAGS_ALL_AVAILABLE_GARBAGE: 16,
    NODE_PERFORMANCE_GC_FLAGS_ALL_EXTERNAL_MEMORY: 32,
    NODE_PERFORMANCE_GC_FLAGS_SCHEDULE_IDLE: 64,
  };

  __builtins.set("perf_hooks", {
    performance: perf,
    Performance: perf.constructor,
    PerformanceEntry,
    PerformanceMark,
    PerformanceMeasure,
    PerformanceResourceTiming,
    PerformanceObserver,
    PerformanceObserverEntryList,
    constants,
    createHistogram: () => makeHistogram(),
    monitorEventLoopDelay: ({ resolution = 10 } = {}) => {
      if (typeof resolution !== "number") throw new TypeError("resolution must be a number");
      if (!Number.isSafeInteger(resolution) || resolution < 1 || resolution > 2147483647) {
        throw new RangeError("resolution must be a positive timer delay");
      }
      const h = makeHistogram(4096);
      let timer = null;
      let previous;
      const sample = () => {
        if (timer === null) return;
        const current = now();
        h.record(Math.round((current - previous) * 1e6));
        previous = current;
        // Schedule from the actual firing time so a stall does not produce
        // a burst of catch-up samples. Monitoring alone must not keep JS alive.
        timer = setTimeout(sample, resolution).unref();
      };
      h.enable = () => {
        if (timer !== null) return false;
        previous = now();
        timer = setTimeout(sample, resolution).unref();
        return true;
      };
      h.disable = () => {
        if (timer === null) return false;
        clearTimeout(timer);
        timer = null;
        return true;
      };
      return h;
    },
  });
}

// ---- node:querystring -------------------------------------------------------------------------
// Classic (non-percent-strict) parse/stringify. `qs`/body-parser can use `querystring` for simple
// bodies; Express's default query parser is `qs` (its own package), so this is the fallback path.
{
  function qsUnescape(s, decodeSpaces) {
    try {
      return decodeURIComponent(s);
    } catch {
      return unescapeBuffer(s, decodeSpaces).toString();
    }
  }
  function decodeFormComponent(s, isValue = false) {
    const text = s.replace(/\+/g, " ");
    // Node's form parser skips '+' while detecting an encoded byte in values, but not in keys.
    const encoded = isValue ? /%\+*[0-9a-f]\+*[0-9a-f]/i : /%[0-9a-f]{2}/i;
    return encoded.test(s) ? qsUnescape(text) : text;
  }
  const qsEscape = (s) => encodeURIComponent(s);

  // A custom decoder sees every key and value that isn't empty, with '+' already turned into %20.
  function customDecoder(decode) {
    return (s) => {
      if (s === "") return s;
      s = s.replace(/\+/g, "%20");
      try {
        return decode(s);
      } catch {
        return querystring.unescape(s, true);
      }
    };
  }

  function parse(str, sep, eq, options) {
    const obj = Object.create(null);
    if (typeof str !== "string" || str.length === 0) return obj;
    sep = sep ? String(sep) : "&";
    eq = eq ? String(eq) : "=";
    const custom = options?.decodeURIComponent;
    const unescape = typeof custom === "function" ? custom : querystring.unescape;
    const decode = unescape === qsUnescape ? decodeFormComponent : customDecoder(unescape);
    // Empty parts count towards the limit, and a value that isn't a positive integer lifts it.
    const maxKeys = typeof options?.maxKeys === "number" ? options.maxKeys : 1000;
    const limit = maxKeys > 0 && Number.isInteger(maxKeys) ? maxKeys : Infinity;
    const parts = str.split(sep);
    if (parts.length > limit) parts.length = limit;
    for (const part of parts) {
      if (part === "") continue;
      const idx = part.indexOf(eq);
      let k, v;
      if (idx < 0) { k = decode(part); v = ""; }
      else { k = decode(part.slice(0, idx)); v = decode(part.slice(idx + eq.length), true); }
      if (k in obj) {
        if (Array.isArray(obj[k])) obj[k].push(v);
        else obj[k] = [obj[k], v];
      } else obj[k] = v;
    }
    return obj;
  }

  const numberIsFinite = Number.isFinite;
  function stringifyPrimitive(value) {
    switch (typeof value) {
      case "string": return value;
      case "number": return numberIsFinite(value) ? "" + value : "";
      case "boolean":
      case "bigint": return "" + value;
      default: return "";
    }
  }

  function stringify(obj, sep, eq, options) {
    if (obj === null || typeof obj !== "object") return "";
    sep = sep || "&";
    eq = eq || "=";
    const custom = options?.encodeURIComponent;
    const encode = typeof custom === "function" ? custom : querystring.escape;
    const pairs = [];
    for (const k of Object.keys(obj)) {
      const v = obj[k];
      const ek = encode(k);
      if (Array.isArray(v)) {
        // A custom encoder can change the array while we read it.
        const length = v.length;
        for (let i = 0; i < length; i++) pairs.push(`${ek}${eq}${encode(stringifyPrimitive(v[i]))}`);
      } else pairs.push(`${ek}${eq}${encode(stringifyPrimitive(v))}`);
    }
    return pairs.join(sep);
  }

  // Node's unescapeBuffer: %XX pairs become bytes, '+' becomes a space only when `decodeSpaces`,
  // malformed escapes stay literal, and char codes are written raw (Uint8Array truncates >0xFF).
  const hexVal = (c) =>
    c >= 0x30 && c <= 0x39 ? c - 0x30 : c >= 0x41 && c <= 0x46 ? c - 0x37 : c >= 0x61 && c <= 0x66 ? c - 0x57 : -1;
  function unescapeBuffer(s, decodeSpaces = false) {
    s = String(s);
    const out = Buffer.alloc(s.length);
    let n = 0;
    for (let i = 0; i < s.length; i++) {
      const c = s.charCodeAt(i);
      if (c === 0x2b /* + */ && decodeSpaces) { out[n++] = 0x20; continue; }
      if (c === 0x25 /* % */ && i + 2 < s.length) {
        const hi = hexVal(s.charCodeAt(i + 1));
        const lo = hexVal(s.charCodeAt(i + 2));
        if (hi >= 0 && lo >= 0) { out[n++] = (hi << 4) | lo; i += 2; continue; }
      }
      out[n++] = c;
    }
    return out.slice(0, n);
  }

  const querystring = { parse, stringify, decode: parse, encode: stringify, escape: qsEscape, unescape: qsUnescape, unescapeBuffer };
  __builtins.set("querystring", querystring);
}

// ---- node:url ---------------------------------------------------------------------------------
// The web `URL`/`URLSearchParams` globals, plus the legacy `url.parse()` that server middleware
// (parseurl, serve-static) calls on request targets like "/path?query" (origin-form, no host).
{
  const querystring = __builtins.get("querystring");
  // Punycode-backed domain converters. Node's use full IDNA/UTS46; lowercasing first covers the
  // mapping step that matters in practice.
  const punycode = __builtins.get("punycode");

  function legacyParse(urlStr, parseQueryString = false, slashesDenoteHost = false) {
    const url = { protocol: null, slashes: null, auth: null, host: null, port: null, hostname: null, hash: null, search: null, query: null, pathname: null, path: null, href: "" };
    let rest = String(urlStr).trim();
    // Backslashes are path separators only before the query or fragment.
    const boundary = rest.search(/[?#]/);
    const end = boundary < 0 ? rest.length : boundary;
    rest = rest.slice(0, end).replace(/\\/g, "/") + rest.slice(end);
    if (!/^javascript:/i.test(rest)) {
      // A character that cannot belong to the authority starts the path. Preserve it there so
      // escaping does not accidentally turn it into a valid hostname character.
      const protocol = /^([a-z0-9.+-]+:)/i.exec(rest);
      const authorityStart = protocol && rest.startsWith("//", protocol[1].length)
        ? protocol[1].length + 2
        : -1;
      if (authorityStart >= 0) {
        const authoritySuffix = rest.slice(authorityStart);
        const authorityBoundary = authoritySuffix.search(/[/?#]/);
        const authorityEnd = authorityBoundary < 0 ? rest.length : authorityStart + authorityBoundary;
        // Node discards ASCII tabs and newlines in the authority instead of treating them as a
        // path boundary. Remove them before looking for characters that really end the host.
        const authority = rest.slice(authorityStart, authorityEnd).replace(/[\t\n\r]/g, "");
        rest = rest.slice(0, authorityStart) + authority + rest.slice(authorityEnd);
        const at = authority.lastIndexOf("@");
        const hostStart = at >= 0 ? at + 1 : 0;
        const unsafe = authority.slice(hostStart).search(/[ "'<>`^{}|]/);
        if (unsafe >= 0) {
          const pathStart = authorityStart + hostStart + unsafe;
          rest = rest.slice(0, pathStart) + "/" + rest.slice(pathStart);
        }
      }
      // Escape only the unsafe legacy URL characters, preserving existing escapes.
      rest = rest.replace(/[\t\n\r "'<>`\\^{}|]/g, ch => ch === "'" ? "%27" : encodeURIComponent(ch));
    }

    const hashIdx = rest.indexOf("#");
    if (hashIdx >= 0) { url.hash = rest.slice(hashIdx); rest = rest.slice(0, hashIdx); }

    const protoMatch = /^([a-z0-9.+-]+:)/i.exec(rest);
    if (protoMatch) { url.protocol = protoMatch[1].toLowerCase(); rest = rest.slice(protoMatch[1].length); }

    if ((url.protocol && rest.startsWith("//")) || (slashesDenoteHost && rest.startsWith("//"))) {
      url.slashes = true;
      rest = rest.slice(2);
      let hostEnd = rest.length;
      for (const ch of ["/", "?", "#"]) { const i = rest.indexOf(ch); if (i >= 0 && i < hostEnd) hostEnd = i; }
      let host = rest.slice(0, hostEnd);
      rest = rest.slice(hostEnd);
      const at = host.lastIndexOf("@");
      if (at >= 0) { url.auth = decodeURIComponent(host.slice(0, at)); host = host.slice(at + 1); }
      // A colon in a bracketed IPv6 hostname is not a port separator.
      const bracketed = host.startsWith("[");
      const endBracket = bracketed ? host.indexOf("]") : -1;
      const colon = bracketed ? endBracket + 1 : host.indexOf(":");
      const name = (colon < 0 ? host : host.slice(0, colon)).toLowerCase();
      const suffix = colon < 0 ? "" : host.slice(colon);
      if ((bracketed && endBracket < 0) || (suffix && !/^:[0-9]*$/.test(suffix))) {
        const error = new TypeError("Invalid port in url");
        error.code = "ERR_INVALID_ARG_VALUE";
        throw error;
      }
      url.port = suffix.length > 1 ? suffix.slice(1) : null;
      url.hostname = bracketed ? name.slice(1, -1) : name;
      if (!bracketed) url.hostname = punycode.toASCII(url.hostname);
      url.host = (bracketed ? name : url.hostname) + (url.port === null ? "" : suffix);
    }

    const qIdx = rest.indexOf("?");
    if (qIdx >= 0) { url.search = rest.slice(qIdx); url.pathname = rest.slice(0, qIdx); }
    else url.pathname = rest;
    if (url.search) url.query = parseQueryString ? querystring.parse(url.search.slice(1)) : url.search.slice(1);
    else url.query = parseQueryString ? Object.create(null) : null;
    if (url.pathname === "" && url.host && slashedProtocol.test(url.protocol)) url.pathname = "/";
    url.path = url.pathname + (url.search || "");
    url.href = format(url);
    return url;
  }

  const invalidArgType = (message) => Object.assign(new TypeError(message), { code: "ERR_INVALID_ARG_TYPE" });
  const slashedProtocol = /^(?:https?|ftp|gopher|file|wss?):$/;

  function formatURL(urlObj, options) {
    if (!options) return urlObj.href;
    if (typeof options !== "object" || Array.isArray(options)) throw invalidArgType('The "options" argument must be of type object.');
    const { fragment, search, auth, unicode } = options;
    const url = new URL(urlObj.href);
    if (fragment != null && !fragment) url.hash = "";
    if (search != null && !search) url.search = "";
    const { href, hostname } = url;
    if (!hostname) return href;
    const start = url.protocol.length + 2;
    const hostStart = url.username || url.password ? href.indexOf("@") + 1 : start;
    return href.slice(0, auth != null && !auth ? start : hostStart)
      + (unicode ? punycode.toUnicode(hostname) : hostname)
      + href.slice(hostStart + hostname.length);
  }

  function format(urlObj, options) {
    if (typeof urlObj === "string") urlObj = legacyParse(urlObj);
    if (typeof urlObj !== "object" || urlObj === null) throw invalidArgType('The "urlObject" argument must be one of type object or string.');
    if (urlObj instanceof URL) return formatURL(urlObj, options);
    let protocol = String(urlObj.protocol || "");
    if (protocol && !protocol.endsWith(":")) protocol += ":";
    let host = "";
    if (urlObj.host) host = String(urlObj.host);
    else if (urlObj.hostname) {
      host = String(urlObj.hostname);
      if (host.includes(":") && !host.startsWith("[")) host = `[${host}]`;
      if (urlObj.port) host += ":" + urlObj.port;
    }
    if (host && urlObj.auth) host = encodeURIComponent(urlObj.auth).replace(/%3A/g, ":") + "@" + host;
    let pathname = String(urlObj.pathname || "").replace(/[?#]/g, encodeURIComponent);
    if (urlObj.slashes || slashedProtocol.test(protocol)) {
      if (urlObj.slashes || host) {
        if (pathname && !pathname.startsWith("/")) pathname = "/" + pathname;
        host = "//" + host;
      } else if (protocol === "file:") host = "//";
    }
    const query = urlObj.query !== null && typeof urlObj.query === "object" ? querystring.stringify(urlObj.query) : "";
    let search = String(urlObj.search || (query && "?" + query)).replace(/#/g, "%23");
    if (search && !search.startsWith("?")) search = "?" + search;
    let hash = String(urlObj.hash || "");
    if (hash && !hash.startsWith("#")) hash = "#" + hash;
    return protocol + host + pathname + search + hash;
  }

  // Drops `.` and `..` from the segments of a path. A `..` above the start is kept only in a relative path.
  function removeDotSegments(segments, absolute) {
    const kept = [];
    let above = 0;
    for (const segment of segments) {
      if (segment === ".") continue;
      if (segment !== "..") kept.push(segment);
      else if (kept.length > (absolute ? 1 : 0)) kept.pop();
      else above++;
    }
    return absolute ? kept : [...Array(above).fill(".."), ...kept];
  }

  // Legacy resolveObject. Unlike `new URL(relative, source)`, the source can be a bare path.
  function resolveObject(source, relative) {
    if (!source) return relative;
    const parse = (url) => legacyParse(typeof url === "string" ? url : format(url), false, true);
    const base = parse(source);
    const target = parse(relative);
    if (target.protocol && target.protocol !== base.protocol) {
      // `http:host/path` leaves out the slashes.
      if (target.host || target.protocol === "file:" || !target.pathname || !slashedProtocol.test(target.protocol)) return target;
      return parse(target.protocol + "//" + target.href.slice(target.protocol.length).replace(/^\/+/, ""));
    }
    if (target.slashes && !target.protocol) {
      target.protocol = base.protocol;
      if (slashedProtocol.test(target.protocol) && target.hostname && !target.pathname) target.pathname = target.path = "/";
      target.href = format(target);
      return target;
    }

    base.hash = target.hash;
    if (target.host !== null) {
      for (const key of ["auth", "host", "port", "hostname"]) base[key] = target[key];
      base.slashes ||= target.slashes;
    }
    const targetPath = target.pathname || "";
    if (target.host !== null || targetPath || target.search) {
      base.search = target.search;
      base.query = target.query;
    }
    // A lone query keeps the path as it is, but a lone hash normalizes it.
    const onlyHash = target.host === null && !targetPath && !target.search && target.hash && base.pathname;
    if (target.host !== null || targetPath || onlyHash) {
      const basePath = base.pathname || "";
      let path = onlyHash ? basePath : targetPath;
      if (!onlyHash && target.host === null && !targetPath.startsWith("/")) {
        path = basePath.slice(0, basePath.lastIndexOf("/") + 1) + targetPath;
        if (base.host && !path.startsWith("/")) path = "/" + path;
      }
      const segments = path.split("/");
      const directory = segments.at(-1) === "" || (/^\.\.?$/.test(segments.at(-1)) && (base.host || segments.length > 1));
      const kept = removeDotSegments(segments, path.startsWith("/"));
      if (directory && !kept.join("/").endsWith("/")) kept.push("");
      base.pathname = kept.join("/") || null;
    }
    base.path = base.pathname || base.search ? (base.pathname || "") + (base.search || "") : null;
    base.href = format(base);
    return base;
  }

  function resolve(from, to) {
    const url = resolveObject(from, to);
    return typeof url === "string" ? url : url.href;
  }

  // What http.request(new URL(...)) uses. Mirrors Node: bracket-free IPv6 hostname, numeric port
  // (only when present), decoded `user:pass` auth.
  function urlToHttpOptions(url) {
    const options = {
      protocol: url.protocol,
      hostname: typeof url.hostname === "string" && url.hostname.startsWith("[") ? url.hostname.slice(1, -1) : url.hostname,
      hash: url.hash,
      search: url.search,
      pathname: url.pathname,
      path: `${url.pathname || ""}${url.search || ""}`,
      href: url.href,
    };
    if (url.port !== "") options.port = Number(url.port);
    if (url.username || url.password) options.auth = `${decodeURIComponent(url.username)}:${decodeURIComponent(url.password)}`;
    return options;
  }

  // Read at call time: the process data properties are installed after this shim runs.
  const isWinPlatform = () => typeof process !== "undefined" && process !== null && process.platform === "win32";

  __builtins.set("url", {
    parse: legacyParse,
    format,
    resolve,
    resolveObject,
    urlToHttpOptions,
    URL,
    URLSearchParams,
    Url: function Url() {},
    domainToASCII: (d) => punycode.toASCII(String(d).toLowerCase()),
    domainToUnicode: (d) => punycode.toUnicode(String(d).toLowerCase()),
    // The URL parser reads "#", "?", and trailing spaces as URL syntax and drops ASCII tab, CR and LF,
    // so those are escaped before parsing. fileURLToPath reads only the pathname and decodes it once.
    fileURLToPath: (u) => {
      const url = typeof u === "string" ? new URL(u) : u;
      if (url.protocol !== "file:") {
        const e = new TypeError("The URL must be of scheme file");
        e.code = "ERR_INVALID_URL_SCHEME";
        throw e;
      }
      if (url.hostname !== "") {
        // The WHATWG parser already maps file://localhost/ to an empty host, so any host left here is nonlocal.
        const e = new TypeError('File URL host must be "localhost" or empty on linux');
        e.code = "ERR_INVALID_FILE_URL_HOST";
        throw e;
      }
      if (/%2f/i.test(url.pathname) || (isWinPlatform() && /%5c/i.test(url.pathname))) {
        const e = new TypeError("File URL path must not include encoded / characters");
        e.code = "ERR_INVALID_FILE_URL_PATH";
        throw e;
      }
      const decoded = decodeURIComponent(url.pathname);
      if (!isWinPlatform()) return decoded;
      // Windows: "/C:/dir/x" becomes "C:\dir\x"; the leading slash goes only before a drive letter.
      const drive = /^\/[A-Za-z]:/.test(decoded) ? decoded.slice(1) : decoded;
      return drive.replace(/\//g, "\\");
    },
    pathToFileURL: (p) => {
      let s = String(p);
      // Like Node, a relative path is resolved against process.cwd() first, so the URL names the absolute location.
      const pathMod = __builtins.get("path");
      if (!pathMod.isAbsolute(s)) s = pathMod.resolve(s);
      if (isWinPlatform()) {
        // Native separators become "/" before escaping, and a drive prefix gets the leading "/" a file URL needs.
        s = s.replace(/\\/g, "/");
        if (/^[A-Za-z]:\//.test(s)) s = "/" + s;
      }
      const escape = isWinPlatform() ? /[%#?\t\n\r ]/g : /[%#?\\\t\n\r ]/g;
      return new URL("file://" + s.replace(escape, (c) => "%" + c.charCodeAt(0).toString(16).toUpperCase().padStart(2, "0")));
    },
  });
}

// node:net now lives in its own glue file (net.js) — its surface grew past the "small shim" bar
// (BlockList, SocketAddress, auto-select-family flags).

// ---- node:assert (and node:assert/strict) -----------------------------------------------------
// Real recursive deep-equality (loose and strict), the throws/rejects matcher forms, and the
// strict-mode view Node exports as `assert.strict` / `require('assert/strict')` — where `equal`
// behaves as `strictEqual`, `deepEqual` as `deepStrictEqual`, etc.
{
  class AssertionError extends Error {
    constructor(opts = {}) {
      super(opts.message || "Assertion failed");
      this.name = "AssertionError";
      this.code = "ERR_ASSERTION";
      this.actual = opts.actual;
      this.expected = opts.expected;
      this.operator = opts.operator;
    }
  }
  const fail = (message) => {
    if (message instanceof Error) throw message;
    throw new AssertionError({ message: typeof message === "string" ? message : "Failed", operator: "fail" });
  };

  function enumerableKeys(value, strict) {
    if (!strict) return Object.keys(value);
    return Reflect.ownKeys(value).filter(key => Object.prototype.propertyIsEnumerable.call(value, key));
  }

  const isObject = (value) => value !== null && typeof value === "object";

  function setMightHaveLoosePrim(a, b, prim) {
    switch (typeof prim) {
      case "undefined":
        return !b.has(null) && a.has(null);
      case "object": // null only (callers filter out non-null objects)
        return !b.has(undefined) && a.has(undefined);
      case "symbol":
        return false;
      case "string":
        prim = +prim;
        // Fall through
      case "number":
        return prim === prim;
      default:
        return true;
    }
  }

  function compareSmallSets(a, b, val, iteratorB, strict, seen) {
    const iteratorA = a.values();
    const firstA = iteratorA.next().value;
    if (deepEq(firstA, val, strict, seen)) {
      if (b.size === 1) return true;
      const secondA = iteratorA.next().value;
      return b.has(secondA) || deepEq(secondA, iteratorB.next().value, strict, seen);
    }
    return a.size !== 1
      && deepEq(iteratorA.next().value, val, strict, seen)
      && (b.size === 1 || b.has(firstA) || deepEq(firstA, iteratorB.next().value, strict, seen));
  }

  function collectionEqual(a, b, isMap, strict, seen) {
    if (a.size !== b.size) return false;
    const sameValue = (key, other) => !isMap || deepEq(a.get(key), b.get(other), strict, seen);
    let rest;
    if (!isMap) {
      const iteratorB = b.values();
      for (const val of iteratorB) {
        if (a.has(val)) continue;
        if (!isObject(val) && (strict || !setMightHaveLoosePrim(a, b, val))) return false;
        if (rest === undefined) {
          if (a.size < 3) return compareSmallSets(a, b, val, iteratorB, strict, seen);
          rest = new Set();
        }
        rest.add(val);
      }
      if (rest === undefined) return true;
    } else {
      // Keys of `b` without an identical entry in `a`. Object keys of a Map are always searched.
      rest = new Set();
      for (const key of b.keys()) {
        if (a.has(key) && !isObject(key) && sameValue(key, key)) continue;
        // Node never pairs null with undefined when `b` has both.
        if (!isObject(key) && (strict || (key == null && b.has(null) && b.has(undefined)))) return false;
        rest.add(key);
      }
    }
    // Loose equality isn't transitive, so the order of the search can change the result. Like Node,
    // try the first candidate, then the others from the end. Each candidate matches only once.
    const candidates = [...rest];
    let start = 0, end = candidates.length - 1, fromStart = true;
    for (const key of a.keys()) {
      if (b.has(key) && !rest.has(key)) continue;
      // The values of an identical primitive key are already known to differ.
      const matches = (other) => (isObject(key) || !Object.is(key, other))
        && deepEq(key, other, strict, seen) && sameValue(key, other);
      if (fromStart && matches(candidates[start])) { start++; continue; }
      const first = fromStart ? start + 1 : start;
      let i = end;
      while (i >= first && !matches(candidates[i])) i--;
      if (i < first) return false;
      fromStart = i !== end;
      candidates[i] = candidates[end--];
    }
    return true;
  }

  // Buffers, DataViews and boxed primitives hold their value outside their enumerable keys.
  const tagOf = (v) => Object.prototype.toString.call(v).slice(8, -1);
  const BYTE_TAGS = new Set(["ArrayBuffer", "SharedArrayBuffer"]);
  function sameHiddenValue(a, b) {
    const tag = tagOf(a), other = tagOf(b);
    const left = dataViewBytes(a), right = dataViewBytes(b);
    if (left || right || BYTE_TAGS.has(tag) || BYTE_TAGS.has(other)) {
      if ((left === undefined) !== (right === undefined)) return false;
      if (tag !== other || a.byteLength !== b.byteLength) return false;
      const x = left || new Uint8Array(a), y = right || new Uint8Array(b);
      // An own `byteLength` can hide a difference in the real lengths.
      return bytesEqual(x, y);
    }
    if (tag !== other) return false;
    // An own Symbol.toStringTag can hide the boxed tag. Node compares only keys for the "Object" tag.
    return (tag === "Object" && other === "Object") || Object.is(boxedValue(a), boxedValue(b));
  }

  // Recursive equality. `strict` compares with SameValueZero + prototypes; loose uses `==` on
  // primitives and ignores prototypes, like Node's deepEqual.
  const { getTime: dateGetTime } = Date.prototype;
  // These methods throw without the internal slot, so a changed prototype can't hide or fake the type.
  const hasSlot = (method) => (v) => { try { method.call(v); return true; } catch { return false; } };
  const getterOf = (type, key) => Object.getOwnPropertyDescriptor(type.prototype, key).get;
  const isDate = hasSlot(dateGetTime);
  const isMap = hasSlot(getterOf(Map, "size"));
  const isSet = hasSlot(getterOf(Set, "size"));
  const hasSource = hasSlot(getterOf(RegExp, "source"));
  const isRegExp = (v) => v !== RegExp.prototype && hasSource(v);
  const isBuffer = hasSlot(getterOf(ArrayBuffer, "byteLength"));
  const isSharedBuffer = hasSlot(getterOf(SharedArrayBuffer, "byteLength"));
  const looseEq = (a, b) => a == b || (a !== a && b !== b);
  function deepEq(a, b, strict, seen) {
    if (strict ? Object.is(a, b) : a === b) return true;
    // `==` would convert an object to compare it with a primitive. Node doesn't.
    if (isObject(a) !== isObject(b)) return false;
    if (typeof a !== "object" || a === null || typeof b !== "object" || b === null) {
      return strict ? Object.is(a, b) : looseEq(a, b);
    }
    if (strict && Object.getPrototypeOf(a) !== Object.getPrototypeOf(b)) return false;
    if (isDate(a) || isDate(b)) {
      if (!(isDate(a) && isDate(b))) return false;
      if (!Object.is(dateGetTime.call(a), dateGetTime.call(b))) return false;
    }
    if (isRegExp(a) || isRegExp(b)) {
      if (!(isRegExp(a) && isRegExp(b))) return false;
      if (a.source !== b.source || a.flags !== b.flags || a.lastIndex !== b.lastIndex) return false;
    }
    // Track only active pairs. A rejected candidate must leave no matches
    // behind, and a cycle must return to the same pair on both sides.
    seen ??= { left: new Map(), right: new Map() };
    if (seen.left.has(a) || seen.right.has(b)) return seen.left.get(a) === b;
    seen.left.set(a, b);
    seen.right.set(b, a);
    const equal = deepObjectEq(a, b, strict, seen);
    seen.left.delete(a);
    seen.right.delete(b);
    return equal;
  }

  function deepObjectEq(a, b, strict, seen) {
    if (isNativeError(a) || isNativeError(b)) {
      if (!sameErrorFields(a, b, (x, y) => deepEq(x, y, strict, seen))) return false;
    }
    if (!sameURLValue(a, b) || !sameHiddenValue(a, b)) return false;
    if (Array.isArray(a) || Array.isArray(b)) {
      if (!Array.isArray(a) || !Array.isArray(b) || a.length !== b.length) return false;
    }
    if (a instanceof Map && b instanceof Map && !collectionEqual(a, b, true, strict, seen)) return false;
    if (a instanceof Set && b instanceof Set && !collectionEqual(a, b, false, strict, seen)) return false;
    if (ArrayBuffer.isView(a) && ArrayBuffer.isView(b) && !(a instanceof DataView)) {
      if (typedArrayName(a) !== typedArrayName(b) || a.length !== b.length) return false;
      // Raw bits tell 0 from -0, and one NaN from another.
      const x = strict ? typedArrayBits(a) : a, y = strict ? typedArrayBits(b) : b;
      for (let i = 0; i < x.length; i++) if (x[i] !== y[i]) return false;
    }
    const ka = enumerableKeys(a, strict), kb = enumerableKeys(b, strict);
    if (ka.length !== kb.length) return false;
    for (const k of ka) {
      if (!Object.prototype.propertyIsEnumerable.call(b, k)) return false;
      if (!deepEq(a[k], b[k], strict, seen)) return false;
    }
    return true;
  }

  // Keys such as "01" and "4294967295" are ordinary properties of an array.
  const isArrayIndex = (key) => typeof key === "string" && String(key >>> 0) === key && key !== "4294967295";

  // Arrays match when `expected` appears in the same order, with any other items in between.
  function partialArrayMatch(actual, expected, seen) {
    if (expected.length > actual.length) return false;
    let next = 0;
    for (let i = 0; i < expected.length; i++, next++) {
      if (!(i in expected)) return partialSparseMatch(actual, expected, next, i, seen);
      // Leave a position in `actual` for each item that is still expected.
      for (const last = actual.length - expected.length + i; ; next++) {
        if (next > last) return false;
        if (!(next in actual)) return partialSparseMatch(actual, expected, next, i, seen);
        if (partialMatch(actual[next], expected[i], seen)) break;
      }
    }
    return true;
  }

  // From the first hole in either array, Node compares only the keys that exist.
  function partialSparseMatch(actual, expected, next, i, seen) {
    const actualKeys = Object.keys(actual), expectedKeys = Object.keys(expected);
    for (; i < expectedKeys.length; i++, next++) {
      const last = actualKeys.length - expectedKeys.length + i;
      while (next <= last && !partialMatch(actual[actualKeys[next]], expected[expectedKeys[i]], seen)) next++;
      if (next > last) return false;
    }
    return true;
  }

  // Each expected entry needs an entry of its own in `actual`. Object keys match by content.
  function partialCollectionMatch(actual, expected, isMap, seen) {
    if (expected.size > actual.size) return false;
    const remaining = new Set(actual.keys());
    for (const key of expected.keys()) {
      const sameValue = (candidate) => !isMap || partialMatch(actual.get(candidate), expected.get(key), seen);
      let found = remaining.has(key) && sameValue(key);
      if (found) remaining.delete(key);
      else if (key !== null && typeof key === "object") {
        for (const candidate of remaining) {
          if (candidate === null || typeof candidate !== "object") continue;
          if (!partialMatch(candidate, key, seen) || !sameValue(candidate)) continue;
          remaining.delete(candidate);
          found = true;
          break;
        }
      }
      if (!found) return false;
    }
    return true;
  }

  // The types whose contents are not in their keys.
  function kindOf(v) {
    if (Array.isArray(v)) return "Array";
    if (ArrayBuffer.isView(v)) return typedArrayName(v) ?? "DataView";
    if (isSet(v)) return "Set";
    if (isMap(v)) return "Map";
    if (isDate(v)) return "Date";
    if (isRegExp(v)) return "RegExp";
    if (isBuffer(v) || isSharedBuffer(v)) return "ArrayBuffer";
  }

  // `expected` (a subset) deep-strict-matches the corresponding parts of `actual`.
  function partialMatch(actual, expected, seen) {
    if (Object.is(actual, expected)) return true;
    if (typeof expected !== "object" || expected === null) return Object.is(actual, expected);
    if (typeof actual !== "object" || actual === null) return false;
    // Track only active pairs, like deepEq. The search above can try a rejected
    // pair again, and a cycle must return to the same pair on both sides.
    seen ??= { left: new Map(), right: new Map() };
    if (seen.left.has(actual) || seen.right.has(expected)) return seen.left.get(actual) === expected;
    seen.left.set(actual, expected);
    seen.right.set(expected, actual);
    const matched = partialObjectMatch(actual, expected, seen);
    seen.left.delete(actual);
    seen.right.delete(expected);
    return matched;
  }

  // Follows the order of Node's objectComparisonStart. An object whose tag is just "Object",
  // such as a Map without its prototype, is compared only by its keys.
  function partialObjectMatch(actual, expected, seen) {
    // Checked first because URL and URLSearchParams have no tag of their own in Lumen.
    if (!sameURLValue(actual, expected)) return false;
    if (actual[Symbol.toStringTag] === undefined && tagOf(actual) === "Object") {
      return tagOf(expected) === "Object" && partialKeysMatch(actual, expected, false, seen);
    }
    const kind = kindOf(actual);
    if (kind !== kindOf(expected)) return false;
    const isView = ArrayBuffer.isView(actual);
    if (kind === undefined) {
      if (tagOf(actual) !== tagOf(expected) || !partialValueMatch(actual, expected, seen)) return false;
    } else if (!isView && actual[Symbol.toStringTag] !== expected[Symbol.toStringTag]) return false;
    const hasItems = kind === "Array" || (isView && kind !== "DataView");
    if (hasItems) {
      const [items, expectedItems] = isView ? [typedArrayBits(actual), typedArrayBits(expected)] : [actual, expected];
      if (!partialArrayMatch(items, expectedItems, seen)) return false;
    } else if (kind === "Map" || kind === "Set") {
      if (!partialCollectionMatch(actual, expected, kind === "Map", seen)) return false;
    } else if (kind === "Date") {
      if (!Object.is(dateGetTime.call(actual), dateGetTime.call(expected))) return false;
    } else if (kind === "RegExp") {
      const { source, flags, lastIndex } = expected;
      if (actual.source !== source || actual.flags !== flags || actual.lastIndex !== lastIndex) return false;
    } else if (kind !== undefined) {
      const bytes = (v) => dataViewBytes(v) ?? new Uint8Array(v);
      if (!partialArrayMatch(bytes(actual), bytes(expected), seen)) return false;
    }
    // The items of arrays and typed arrays were matched by order above.
    return partialKeysMatch(actual, expected, hasItems, seen);
  }

  // Errors, boxed primitives and the objects that can't be read.
  function partialValueMatch(actual, expected, seen) {
    const isError = (v) => isNativeError(v) || v instanceof Error;
    if (isError(actual) !== isError(expected)) return false;
    if (isError(expected)) {
      for (const key of ["message", "name", "cause", "errors"]) {
        // Enumerable fields are compared with the other keys.
        if (Object.prototype.propertyIsEnumerable.call(expected, key)) continue;
        const value = expected[key];
        if (value === undefined || (key === "message" && value === "")) continue;
        if (!partialMatch(actual[key], value, seen)) return false;
      }
      if (Object.hasOwn(expected, "cause") && !Object.hasOwn(actual, "cause")) return false;
    }
    if (!Object.is(boxedValue(actual), boxedValue(expected))) return false;
    // Weak collections and promises can't be read, so only the same object is equal.
    return ![WeakMap, WeakSet, Promise].some((type) => actual instanceof type);
  }

  function partialKeysMatch(actual, expected, skipItems, seen) {
    for (const k of enumerableKeys(expected, true)) {
      if (skipItems && isArrayIndex(k)) continue;
      if (!Object.prototype.propertyIsEnumerable.call(actual, k)) return false;
      if (!partialMatch(actual[k], expected[k], seen)) return false;
    }
    return true;
  }

  const strictEqual = (a, b, m) => { if (!Object.is(a, b)) throw new AssertionError({ message: m, actual: a, expected: b, operator: "strictEqual" }); };
  const notStrictEqual = (a, b, m) => { if (Object.is(a, b)) throw new AssertionError({ message: m, actual: a, expected: b, operator: "notStrictEqual" }); };
  const equal = (a, b, m) => { if (!looseEq(a, b)) throw new AssertionError({ message: m, actual: a, expected: b, operator: "==" }); };
  const notEqual = (a, b, m) => { if (looseEq(a, b)) throw new AssertionError({ message: m, actual: a, expected: b, operator: "!=" }); };
  const deepEqual = (a, b, m) => { if (!deepEq(a, b, false)) throw new AssertionError({ message: m, actual: a, expected: b, operator: "deepEqual" }); };
  const notDeepEqual = (a, b, m) => { if (deepEq(a, b, false)) throw new AssertionError({ message: m, actual: a, expected: b, operator: "notDeepEqual" }); };
  function prototypeLabel(proto) {
    if (proto === null) return "null";
    // Inspect data descriptors only. Formatting a failure must not run
    // application getters on the compared objects or their constructors.
    const ctor = Object.getOwnPropertyDescriptor(proto, "constructor")?.value;
    const name = typeof ctor === "function" && Object.getOwnPropertyDescriptor(ctor, "name")?.value;
    return typeof name === "string" && name ? name + ".prototype" : "anonymous prototype";
  }
  const deepStrictEqual = (a, b, m) => {
    if (deepEq(a, b, true)) return;
    if (m === undefined && a !== null && b !== null && typeof a === "object" && typeof b === "object") {
      try {
        const actual = Object.getPrototypeOf(a), expected = Object.getPrototypeOf(b);
        if (actual !== expected) {
          m = "Different prototypes (actual " + prototypeLabel(actual) + ", expected " + prototypeLabel(expected) + ")";
        }
      } catch { /* A proxy can refuse inspection. Keep the original assertion failure. */ }
    }
    throw new AssertionError({ message: m, actual: a, expected: b, operator: "deepStrictEqual" });
  };
  const notDeepStrictEqual = (a, b, m) => { if (deepEq(a, b, true)) throw new AssertionError({ message: m, actual: a, expected: b, operator: "notDeepStrictEqual" }); };
  const partialDeepStrictEqual = (a, b, m) => { if (!partialMatch(a, b)) throw new AssertionError({ message: m, actual: a, expected: b, operator: "partialDeepStrictEqual" }); };

  const regexpTest = Function.prototype.call.bind(RegExp.prototype.test);
  function checkMatch(str, re, message, operator) {
    if (!(re instanceof RegExp)) {
      throw Object.assign(new TypeError('The "regexp" argument must be an instance of RegExp'), {
        code: "ERR_INVALID_ARG_TYPE",
      });
    }
    if (typeof str === "string" && regexpTest(re, str) === (operator === "match")) return;
    if (message instanceof Error) throw message;
    if (message === undefined && typeof str !== "string") message = 'The "string" argument must be of type string';
    throw new AssertionError({ message, actual: str, expected: re, operator });
  }
  const match = (str, re, m) => checkMatch(str, re, m, "match");
  const doesNotMatch = (str, re, m) => checkMatch(str, re, m, "doesNotMatch");

  // Does a caught error satisfy `expected` (a constructor, RegExp, validation fn, or object of
  // properties to deep-match)?
  function matchError(err, expected) {
    if (expected == null) return true;
    if (typeof expected === "function") {
      if (expected.prototype !== undefined && (err instanceof expected)) return true;
      if (expected === Error || Error.isPrototypeOf(expected)) return err instanceof expected;
      return expected(err) === true; // validation function
    }
    if (expected instanceof RegExp) return expected.test(String(err));
    if (typeof expected === "object") {
      if (err === null || (typeof err !== "object" && typeof err !== "function")) return false;
      if (expected instanceof Error) {
        if (!matchErrorField(err.name, expected.name) || !matchErrorField(err.message, expected.message)) return false;
      }
      for (const k of Object.keys(expected)) { if (!matchErrorField(err[k], expected[k])) return false; }
      return true;
    }
    return false;
  }
  // A RegExp in a validation object also matches a string property it tests true against.
  function matchErrorField(actual, expected) {
    if (typeof actual === "string" && expected instanceof RegExp && expected.test(actual)) return true;
    return deepEq(actual, expected, true);
  }

  // doesNotThrow/doesNotReject accept only a constructor, a validation function or a RegExp.
  function matchUnwantedError(err, expected) {
    if (!expected) return true;
    if (typeof expected === "function" || expected instanceof RegExp) return matchError(err, expected);
    const received = typeof expected === "bigint" ? `type bigint (${expected}n)`
      : typeof expected !== "object" ? `type ${typeof expected} (${String(expected)})`
      : expected.constructor?.name ? `an instance of ${expected.constructor.name}`
      : __builtins.get("util").inspect(expected, { depth: -1 });
    const error = new TypeError(`The "expected" argument must be of type function or an instance of RegExp. Received ${received}`);
    error.code = "ERR_INVALID_ARG_TYPE";
    throw error;
  }

  const invalidArg = (code, message) => Object.assign(new TypeError(message), { code });

  // Without this, calling something that isn't a function would count as the expected exception.
  function checkFn(fn) {
    if (typeof fn === "function") return;
    throw invalidArg("ERR_INVALID_ARG_TYPE", `The "fn" argument must be of type function. Received ${describeReceived(fn)}`);
  }

  // `throws(fn, "text")` takes the text as the message, never as the expected error.
  function checkExpectedError(expected, argCount) {
    if (expected == null || typeof expected === "function" || typeof expected === "object") return;
    if (typeof expected === "string" && argCount < 3) return;
    throw invalidArg("ERR_INVALID_ARG_TYPE",
      `The "error" argument must be of type function or an instance of Error, RegExp, or Object. Received ${describeReceived(expected)}`);
  }

  // Passing the thrown text as the message looks like a check of the error, but checks nothing.
  function checkAmbiguousMessage(err, message) {
    const fromError = typeof err === "object" && err !== null;
    if ((fromError ? err.message : err) !== message) return;
    throw invalidArg("ERR_AMBIGUOUS_ARGUMENT",
      `The "error/message" argument is ambiguous. The error ${fromError ? "message " : ""}"${message}" is identical to the message.`);
  }

  // An object without keys would match any error.
  function checkEmptyExpected(err, expected) {
    if (typeof expected !== "object" || expected === null || expected instanceof RegExp || expected instanceof Error) return;
    if (err === null || typeof err !== "object" || Object.keys(expected).length > 0) return;
    throw invalidArg("ERR_INVALID_ARG_VALUE",
      `The argument 'error' may not be an empty object. Received ${__builtins.get("util").inspect(expected)}`);
  }

  function throws(fn, expected, message) {
    checkFn(fn);
    let err, thrown = false;
    try { fn(); } catch (e) { thrown = true; err = e; }
    // Node runs the function before it checks the other arguments.
    checkExpectedError(expected, arguments.length);
    const textOnly = typeof expected === "string";
    if (textOnly) { message = expected; expected = undefined; }
    if (!thrown) fail(message || "Missing expected exception.");
    if (textOnly) checkAmbiguousMessage(err, message);
    checkEmptyExpected(err, expected);
    if (expected !== undefined && !matchError(err, expected)) {
      throw new AssertionError({ message: message || "The error did not match the expected criteria.", actual: err, expected, operator: "throws" });
    }
  }
  function doesNotThrow(fn, expected, message) {
    checkFn(fn);
    if (typeof expected === "string") { message = expected; expected = undefined; }
    try { fn(); } catch (e) {
      if (matchUnwantedError(e, expected)) {
        fail(new AssertionError({ message: `Got unwanted exception.${message ? " " + message : ""}`, actual: e, operator: "doesNotThrow" }));
      }
      throw e;
    }
  }
  async function rejects(promiseOrFn, expected, message) {
    let err, rejected = false;
    try { await (typeof promiseOrFn === "function" ? promiseOrFn() : promiseOrFn); }
    catch (e) { rejected = true; err = e; }
    // Checked after the await, so that the rejection is always handled.
    checkExpectedError(expected, arguments.length);
    const textOnly = typeof expected === "string";
    if (textOnly) { message = expected; expected = undefined; }
    if (!rejected) fail(message || "Missing expected rejection.");
    if (textOnly) checkAmbiguousMessage(err, message);
    checkEmptyExpected(err, expected);
    if (expected !== undefined && !matchError(err, expected)) {
      throw new AssertionError({ message: message || "The error did not match the expected criteria.", actual: err, expected, operator: "rejects" });
    }
  }
  async function doesNotReject(promiseOrFn, expected, message) {
    if (typeof expected === "string") { message = expected; expected = undefined; }
    try { await (typeof promiseOrFn === "function" ? promiseOrFn() : promiseOrFn); }
    catch (e) {
      if (matchUnwantedError(e, expected)) {
        fail(new AssertionError({ message: `Got unwanted rejection.${message ? " " + message : ""}`, actual: e, operator: "doesNotReject" }));
      }
      throw e;
    }
  }

  // Deprecated in Node, still exported: verifies functions are called an exact number of times.
  class CallTracker {
    constructor() { this._records = []; }
    calls(fn, exact) {
      if (typeof fn === "number") { exact = fn; fn = undefined; }
      if (fn === undefined) fn = () => {};
      if (exact === undefined) exact = 1;
      const rec = { actual: 0, expected: exact, operator: fn.name || "<anonymous>" };
      this._records.push(rec);
      return (...args) => { rec.actual++; return fn(...args); };
    }
    report() {
      return this._records
        .filter((r) => r.actual !== r.expected)
        .map((r) => ({ message: `Expected the ${r.operator} function to be executed ${r.expected} time(s) but was executed ${r.actual} time(s).`, actual: r.actual, expected: r.expected, operator: r.operator, stack: {} }));
    }
    getCalls() { return []; }
    verify() {
      const failed = this.report();
      if (failed.length) throw new AssertionError({ message: failed.map((f) => f.message).join("\n"), operator: "verify" });
    }
    reset() { this._records = []; }
  }

  function assert(value, message) {
    if (!value) throw new AssertionError({ message: message || "The expression evaluated to a falsy value:", actual: value, expected: true, operator: "==" });
  }
  Object.assign(assert, {
    ok: assert, fail, strictEqual, notStrictEqual, equal, notEqual,
    deepEqual, notDeepEqual, deepStrictEqual, notDeepStrictEqual, partialDeepStrictEqual,
    match, doesNotMatch, throws, doesNotThrow, rejects, doesNotReject,
    ifError: (err) => { if (err !== null && err !== undefined) throw new AssertionError({ message: `ifError got unwanted exception: ${err && err.message ? err.message : err}`, actual: err, expected: null, operator: "ifError" }); },
    AssertionError, CallTracker,
  });

  // The strict view: same surface, but the loose comparators become their strict counterparts.
  function strict(value, message) { return assert(value, message); }
  Object.assign(strict, assert, {
    equal: strictEqual,
    notEqual: notStrictEqual,
    deepEqual: deepStrictEqual,
    notDeepEqual: notDeepStrictEqual,
  });
  strict.ok = strict;
  strict.strict = strict;
  assert.strict = strict;

  __builtins.set("assert", assert);
  __builtins.set("assert/strict", strict);
}

// ---- node:string_decoder ----------------------------------------------------------------------
// Streaming multibyte-safe decode (a chunk can split a character). Backed by TextDecoder's own
// streaming mode for utf-8. UTF-16LE and base64 hold incomplete units back for the next chunk;
// the remaining encodings map every byte on its own, so Buffer.toString per-chunk is enough.
{
  // A function constructor, NOT a class: iconv-lite inherits via `StringDecoder.call(this, enc)`
  // + `Child.prototype = StringDecoder.prototype`, which a class constructor rejects ("cannot be
  // invoked without new").
  const encodingNames = new Map([
    ["utf8", "utf8"], ["utf-8", "utf8"],
    ["utf16le", "utf16le"], ["utf-16le", "utf16le"], ["ucs2", "utf16le"], ["ucs-2", "utf16le"],
    ["latin1", "latin1"], ["binary", "latin1"], ["ascii", "ascii"],
    ["hex", "hex"], ["base64", "base64"], ["base64url", "base64url"],
  ]);
  function StringDecoder(encoding) {
    // Only a missing or empty encoding means UTF-8. Other falsy values are unknown encodings.
    const name = encoding == null || encoding === "" ? "utf8" : String(encoding);
    this.encoding = encodingNames.get(name.toLowerCase());
    if (this.encoding === undefined) {
      throw Object.assign(new TypeError(`Unknown encoding: ${name}`), { code: "ERR_UNKNOWN_ENCODING" });
    }
    this._utf8 = this.encoding === "utf8";
    if (this._utf8) this._dec = new TextDecoder("utf-8", { ignoreBOM: true });
    this._utf16 = this.encoding === "utf16le";
    this._unit = this._utf16 ? 2 : this.encoding.startsWith("base64") ? 3 : 1;
    this._pending = Buffer.alloc(0);
  }
  StringDecoder.prototype.write = function (buffer) {
    // A string is already decoded.
    if (typeof buffer === "string") return buffer;
    if (!ArrayBuffer.isView(buffer)) {
      throw Object.assign(new TypeError(
        `The "buf" argument must be an instance of Buffer, TypedArray, or DataView. Received ${describeReceived(buffer)}`
      ), { code: "ERR_INVALID_ARG_TYPE" });
    }
    if (this._utf8) return this._dec.decode(buffer, { stream: true });
    const bytes = Buffer.from(buffer.buffer, buffer.byteOffset, buffer.byteLength);
    if (this._unit === 1) return bytes.toString(this.encoding);
    const data = this._pending.length ? Buffer.concat([this._pending, bytes]) : bytes;
    let end = data.length - (data.length % this._unit);
    // A high surrogate waits for its low half.
    if (this._utf16 && end > 0 && (data[end - 1] & 0xfc) === 0xd8) end -= 2;
    this._pending = Buffer.from(data.subarray(end));
    return data.toString(this.encoding, 0, end);
  };
  StringDecoder.prototype.end = function (buffer) {
    const out = buffer === undefined ? "" : this.write(buffer);
    if (this._utf8) return out + this._dec.decode();
    // Base64 pads what is left; half of a UTF-16 code unit can't be decoded and is dropped.
    const left = this._pending;
    this._pending = Buffer.alloc(0);
    return out + left.toString(this.encoding, 0, this._utf16 ? left.length & ~1 : left.length);
  };
  __builtins.set("string_decoder", { StringDecoder });
}

// ---- node:tty ---------------------------------------------------------------------------------
// We run behind pipes, never a terminal — isatty is always false (debug uses it for colors).
__builtins.set("tty", {
  isatty: () => false,
  ReadStream: function () { throw new Error("node:tty streams are not supported"); },
  WriteStream: function () { throw new Error("node:tty streams are not supported"); },
});


// ---- node:zlib --------------------------------------------------------------------------------
// Real gzip/deflate/Brotli/Zstd/crc32 over shared native codec ops: sync, async-callback, and
// Transform-stream forms, plus the full constants/codes tables.
{
  const codecs = {
    gzip: null, gunzip: null, deflate: null, inflate: null,
    deflateRaw: null, inflateRaw: null,
    brotliCompress: __zlib.brotliCompress, brotliDecompress: __zlib.brotliDecompress,
    zstdCompress: __zlib.zstdCompress, zstdDecompress: __zlib.zstdDecompress,
  };

  const toBuf = (input, enc) => (input instanceof Uint8Array ? input : Buffer.from(input, enc));
  const dictionaryBytes = (options) => {
    const dict = options?.dictionary;
    if (dict === undefined) return;
    if (dict instanceof ArrayBuffer) return new Uint8Array(dict);
    if (ArrayBuffer.isView(dict)) return new Uint8Array(dict.buffer, dict.byteOffset, dict.byteLength);
    throw new TypeError("dictionary must be an ArrayBuffer or view");
  };
  const sync = (fn) => (input) => Buffer.from(fn(toBuf(input)));
  const asyncOf = (syncFn) => (input, opts, cb) => {
    if (typeof opts === "function") cb = opts;
    queueMicrotask(() => {
      try {
        cb(null, syncFn(input, opts));
      } catch (e) {
        cb(e);
      }
    });
  };

  const zlib = {};

  // A Transform subclass that buffers input and (de)compresses it whole on flush (the codec is
  // one-shot). `stream` (node:stream) is resolved lazily on first construction: shims.js loads
  // before stream.js, so the class can't `extends Transform` until the user actually needs it.
  const defineStreamClass = (className, syncFn) => {
    Object.defineProperty(zlib, className, {
      enumerable: true,
      configurable: true,
      get() {
        const Transform = __builtins.get("stream").Transform;
        // minizlib temporarily replaces Buffer.concat while processing a chunk.
        const concat = Buffer.concat;
        function Codec(options) {
          if (!(this instanceof Codec)) return new Codec(options);
          Transform.call(this, options);
          this._chunks = [];
          this._codecOptions = options;
          this._handle = { close: () => { this._chunks.length = 0; } };
        }
        defineMethods(Codec, class extends Transform {
          close() {
            this._handle?.close();
            this._handle = null;
          }
          // The native codecs are one-shot. Keep owned input until the final
          // chunk so tar writers produce one complete gzip member.
          _processChunk(chunk, flushFlag) {
            if (!this._handle) throw new Error("zlib binding closed");
            if (flushFlag !== zlib.constants.Z_NO_FLUSH && flushFlag !== zlib.constants.Z_FINISH) {
              throw new Error("Intermediate synchronous zlib flushes are not supported");
            }
            if (chunk.length) this._chunks.push(Buffer.from(chunk));
            if (flushFlag === zlib.constants.Z_NO_FLUSH) return Buffer.alloc(0);
            try {
              return syncFn(concat(this._chunks), this._codecOptions);
            } finally {
              this.close();
            }
          }
          _transform(chunk, enc, next) {
            this._chunks.push(Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk, enc));
            next();
          }
          _flush(done) {
            try {
              this.push(syncFn(Buffer.concat(this._chunks), this._codecOptions));
              done();
            } catch (e) {
              done(e);
            }
          }
        });
        // Node's Zstd streams are classes, which reject a call without `new`.
        const cls = className.startsWith("Zstd") ? class extends Codec {} : Codec;
        Object.defineProperty(cls, "name", { value: className });
        Object.defineProperty(zlib, className, {
          value: cls,
          enumerable: true,
          configurable: true,
          writable: true,
        });
        return cls;
      },
    });
  };

  for (const [name, fn] of Object.entries(codecs)) {
    const cap = name[0].toUpperCase() + name.slice(1);
    const syncFn = fn ? sync(fn) : __zlib.bindSync(name, Buffer.prototype, toBuf, dictionaryBytes);
    zlib[`${name}Sync`] = syncFn;
    zlib[name] = asyncOf(syncFn);
    // Gzip / Gunzip / Deflate / Inflate / DeflateRaw / InflateRaw (+ their create* factories).
    defineStreamClass(cap, syncFn);
    zlib[`create${cap}`] = (options) => new zlib[cap](options);
  }
  // Aliases Node exposes: `unzip` auto-detects gzip vs. zlib framing — our gunzip covers gzip.
  zlib.unzipSync = zlib.gunzipSync;
  zlib.unzip = zlib.gunzip;
  defineStreamClass("Unzip", zlib.gunzipSync);
  zlib.createUnzip = (options) => new zlib.Unzip(options);

  // Real CRC-32 (Node's zlib.crc32(data[, value])), chainable via the optional seed.
  zlib.crc32 = (data, value = 0) => __zlib.crc32(toBuf(data), value >>> 0);

  // The full constants table Node exposes (copied verbatim from Node v22), and the bidirectional
  // return-code map (`codes[Z_OK] === 0` and `codes[0] === "Z_OK"`).
  zlib.constants = {
    Z_NO_FLUSH: 0, Z_PARTIAL_FLUSH: 1, Z_SYNC_FLUSH: 2, Z_FULL_FLUSH: 3, Z_FINISH: 4, Z_BLOCK: 5,
    Z_OK: 0, Z_STREAM_END: 1, Z_NEED_DICT: 2, Z_ERRNO: -1, Z_STREAM_ERROR: -2, Z_DATA_ERROR: -3,
    Z_MEM_ERROR: -4, Z_BUF_ERROR: -5, Z_VERSION_ERROR: -6, Z_NO_COMPRESSION: 0, Z_BEST_SPEED: 1,
    Z_BEST_COMPRESSION: 9, Z_DEFAULT_COMPRESSION: -1, Z_FILTERED: 1, Z_HUFFMAN_ONLY: 2, Z_RLE: 3,
    Z_FIXED: 4, Z_DEFAULT_STRATEGY: 0, ZLIB_VERNUM: 4865, DEFLATE: 1, INFLATE: 2, GZIP: 3,
    GUNZIP: 4, DEFLATERAW: 5, INFLATERAW: 6, UNZIP: 7, BROTLI_DECODE: 8, BROTLI_ENCODE: 9,
    ZSTD_DECOMPRESS: 11, ZSTD_COMPRESS: 10, Z_MIN_WINDOWBITS: 8, Z_MAX_WINDOWBITS: 15,
    Z_DEFAULT_WINDOWBITS: 15, Z_MIN_CHUNK: 64, Z_MAX_CHUNK: null, Z_DEFAULT_CHUNK: 16384,
    Z_MIN_MEMLEVEL: 1, Z_MAX_MEMLEVEL: 9, Z_DEFAULT_MEMLEVEL: 8, Z_MIN_LEVEL: -1, Z_MAX_LEVEL: 9,
    Z_DEFAULT_LEVEL: -1, BROTLI_OPERATION_PROCESS: 0, BROTLI_OPERATION_FLUSH: 1,
    BROTLI_OPERATION_FINISH: 2, BROTLI_OPERATION_EMIT_METADATA: 3, BROTLI_PARAM_MODE: 0,
    BROTLI_MODE_GENERIC: 0, BROTLI_MODE_TEXT: 1, BROTLI_MODE_FONT: 2, BROTLI_DEFAULT_MODE: 0,
    BROTLI_PARAM_QUALITY: 1, BROTLI_MIN_QUALITY: 0, BROTLI_MAX_QUALITY: 11,
    BROTLI_DEFAULT_QUALITY: 11, BROTLI_PARAM_LGWIN: 2, BROTLI_MIN_WINDOW_BITS: 10,
    BROTLI_MAX_WINDOW_BITS: 24, BROTLI_LARGE_MAX_WINDOW_BITS: 30, BROTLI_DEFAULT_WINDOW: 22,
    BROTLI_PARAM_LGBLOCK: 3, BROTLI_MIN_INPUT_BLOCK_BITS: 16, BROTLI_MAX_INPUT_BLOCK_BITS: 24,
    BROTLI_PARAM_DISABLE_LITERAL_CONTEXT_MODELING: 4, BROTLI_PARAM_SIZE_HINT: 5,
    BROTLI_PARAM_LARGE_WINDOW: 6, BROTLI_PARAM_NPOSTFIX: 7, BROTLI_PARAM_NDIRECT: 8,
    BROTLI_DECODER_RESULT_ERROR: 0, BROTLI_DECODER_RESULT_SUCCESS: 1,
    BROTLI_DECODER_RESULT_NEEDS_MORE_INPUT: 2, BROTLI_DECODER_RESULT_NEEDS_MORE_OUTPUT: 3,
    BROTLI_DECODER_PARAM_DISABLE_RING_BUFFER_REALLOCATION: 0, BROTLI_DECODER_PARAM_LARGE_WINDOW: 1,
    BROTLI_DECODER_NO_ERROR: 0, BROTLI_DECODER_SUCCESS: 1, BROTLI_DECODER_NEEDS_MORE_INPUT: 2,
    BROTLI_DECODER_NEEDS_MORE_OUTPUT: 3, BROTLI_DECODER_ERROR_FORMAT_EXUBERANT_NIBBLE: -1,
    BROTLI_DECODER_ERROR_FORMAT_RESERVED: -2, BROTLI_DECODER_ERROR_FORMAT_EXUBERANT_META_NIBBLE: -3,
    BROTLI_DECODER_ERROR_FORMAT_SIMPLE_HUFFMAN_ALPHABET: -4,
    BROTLI_DECODER_ERROR_FORMAT_SIMPLE_HUFFMAN_SAME: -5, BROTLI_DECODER_ERROR_FORMAT_CL_SPACE: -6,
    BROTLI_DECODER_ERROR_FORMAT_HUFFMAN_SPACE: -7, BROTLI_DECODER_ERROR_FORMAT_CONTEXT_MAP_REPEAT: -8,
    BROTLI_DECODER_ERROR_FORMAT_BLOCK_LENGTH_1: -9, BROTLI_DECODER_ERROR_FORMAT_BLOCK_LENGTH_2: -10,
    BROTLI_DECODER_ERROR_FORMAT_TRANSFORM: -11, BROTLI_DECODER_ERROR_FORMAT_DICTIONARY: -12,
    BROTLI_DECODER_ERROR_FORMAT_WINDOW_BITS: -13, BROTLI_DECODER_ERROR_FORMAT_PADDING_1: -14,
    BROTLI_DECODER_ERROR_FORMAT_PADDING_2: -15, BROTLI_DECODER_ERROR_FORMAT_DISTANCE: -16,
    BROTLI_DECODER_ERROR_DICTIONARY_NOT_SET: -19, BROTLI_DECODER_ERROR_INVALID_ARGUMENTS: -20,
    BROTLI_DECODER_ERROR_ALLOC_CONTEXT_MODES: -21, BROTLI_DECODER_ERROR_ALLOC_TREE_GROUPS: -22,
    BROTLI_DECODER_ERROR_ALLOC_CONTEXT_MAP: -25, BROTLI_DECODER_ERROR_ALLOC_RING_BUFFER_1: -26,
    BROTLI_DECODER_ERROR_ALLOC_RING_BUFFER_2: -27, BROTLI_DECODER_ERROR_ALLOC_BLOCK_TYPE_TREES: -30,
    BROTLI_DECODER_ERROR_UNREACHABLE: -31, ZSTD_e_continue: 0, ZSTD_e_flush: 1, ZSTD_e_end: 2,
    ZSTD_fast: 1, ZSTD_dfast: 2, ZSTD_greedy: 3, ZSTD_lazy: 4, ZSTD_lazy2: 5, ZSTD_btlazy2: 6,
    ZSTD_btopt: 7, ZSTD_btultra: 8, ZSTD_btultra2: 9, ZSTD_c_compressionLevel: 100,
    ZSTD_c_windowLog: 101, ZSTD_c_hashLog: 102, ZSTD_c_chainLog: 103, ZSTD_c_searchLog: 104,
    ZSTD_c_minMatch: 105, ZSTD_c_targetLength: 106, ZSTD_c_strategy: 107,
    ZSTD_c_enableLongDistanceMatching: 160, ZSTD_c_ldmHashLog: 161, ZSTD_c_ldmMinMatch: 162,
    ZSTD_c_ldmBucketSizeLog: 163, ZSTD_c_ldmHashRateLog: 164, ZSTD_c_contentSizeFlag: 200,
    ZSTD_c_checksumFlag: 201, ZSTD_c_dictIDFlag: 202, ZSTD_c_nbWorkers: 400, ZSTD_c_jobSize: 401,
    ZSTD_c_overlapLog: 402, ZSTD_d_windowLogMax: 100, ZSTD_CLEVEL_DEFAULT: 3,
    ZSTD_error_no_error: 0, ZSTD_error_GENERIC: 1, ZSTD_error_prefix_unknown: 10,
    ZSTD_error_version_unsupported: 12, ZSTD_error_frameParameter_unsupported: 14,
    ZSTD_error_frameParameter_windowTooLarge: 16, ZSTD_error_corruption_detected: 20,
    ZSTD_error_checksum_wrong: 22, ZSTD_error_literals_headerWrong: 24,
    ZSTD_error_dictionary_corrupted: 30, ZSTD_error_dictionary_wrong: 32,
    ZSTD_error_dictionaryCreation_failed: 34, ZSTD_error_parameter_unsupported: 40,
    ZSTD_error_parameter_combination_unsupported: 41, ZSTD_error_parameter_outOfBound: 42,
    ZSTD_error_tableLog_tooLarge: 44, ZSTD_error_maxSymbolValue_tooLarge: 46,
    ZSTD_error_maxSymbolValue_tooSmall: 48, ZSTD_error_stabilityCondition_notRespected: 50,
    ZSTD_error_stage_wrong: 60, ZSTD_error_init_missing: 62, ZSTD_error_memory_allocation: 64,
    ZSTD_error_workSpace_tooSmall: 66, ZSTD_error_dstSize_tooSmall: 70,
    ZSTD_error_srcSize_wrong: 72, ZSTD_error_dstBuffer_null: 74,
    ZSTD_error_noForwardProgress_destFull: 80, ZSTD_error_noForwardProgress_inputEmpty: 82,
  };
  zlib.codes = {
    "-6": "Z_VERSION_ERROR", "-5": "Z_BUF_ERROR", "-4": "Z_MEM_ERROR", "-3": "Z_DATA_ERROR",
    "-2": "Z_STREAM_ERROR", "-1": "Z_ERRNO", 0: "Z_OK", 1: "Z_STREAM_END", 2: "Z_NEED_DICT",
    Z_OK: 0, Z_STREAM_END: 1, Z_NEED_DICT: 2, Z_ERRNO: -1, Z_STREAM_ERROR: -2, Z_DATA_ERROR: -3,
    Z_MEM_ERROR: -4, Z_BUF_ERROR: -5, Z_VERSION_ERROR: -6,
  };

  __builtins.set("zlib", zlib);
}
