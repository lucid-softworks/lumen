// URL + URLSearchParams over the native parser. Setters recompose + reparse, so every
// mutation goes through the same validation as the constructor.

// Web IDL USVString is ToString followed by replacing unpaired surrogate units.
const urlUSVString = (v) => __url.usvString(v);

function formDecode(s) {
  const out = [];
  if (s.startsWith("?")) s = s.slice(1);
  if (s === "") return out;
  for (const part of s.split("&")) {
    if (part === "") continue;
    const eq = part.indexOf("=");
    const rawK = eq >= 0 ? part.slice(0, eq) : part;
    const rawV = eq >= 0 ? part.slice(eq + 1) : "";
    out.push([__url.decodeFormComponent(rawK), __url.decodeFormComponent(rawV)]);
  }
  return out;
}

function formEncode(list) {
  const enc = (x) => encodeURIComponent(x)
    .replace(/[!'()~]/g, (c) => `%${c.charCodeAt(0).toString(16).toUpperCase()}`)
    .replace(/%20/g, "+");
  return list.map(([k, v]) => `${enc(k)}=${enc(v)}`).join("&");
}

const searchParamsIteratorPrototype = Iterator.prototype;

function searchParamsIterator(params, kind) {
  let index = 0;
  return {
    __proto__: searchParamsIteratorPrototype,
    next() {
      // Mutations, including assigning URL.search, may replace the list between steps.
      const list = params._list;
      if (index >= list.length) return { value: undefined, done: true };
      const [name, value] = list[index++];
      return { value: kind === "key" ? name : kind === "value" ? value : [name, value], done: false };
    },
  };
}

class URLSearchParams {
  constructor(init = "") {
    uncloneableObjects.add(this);
    Object.defineProperties(this, {
      _list: { value: [], writable: true, configurable: true },
      _onchange: { value: null, writable: true, configurable: true },
    });
    if (typeof init === "string") {
      this._list = formDecode(urlUSVString(init));
    } else if (init instanceof URLSearchParams) {
      this._list = init._list.map((p) => [...p]);
    } else if (init && (typeof init === "object" || typeof init === "function")) {
      const iterator = init[Symbol.iterator];
      if (iterator == null) {
        // Record conversion collapses keys that become equal after USVString
        // conversion, retaining the first insertion position and last value.
        const record = new Map();
        for (const k of Reflect.ownKeys(init)) {
          if (!Object.getOwnPropertyDescriptor(init, k)?.enumerable) continue;
          const name = urlUSVString(k);
          record.set(name, urlUSVString(init[k]));
        }
        this._list = Array.from(record);
      } else {
        // Reuse the retrieved method with its original receiver.
        const entries = { [Symbol.iterator]: () => Reflect.apply(iterator, init, []) };
        for (const pair of entries) {
          const tuple = [];
          if (pair !== null && (typeof pair === "object" || typeof pair === "function")) {
            // Convert each item before advancing the iterator, which can mutate it.
            for (const item of pair) tuple.push(urlUSVString(item));
          }
          if (tuple.length !== 2) {
            throw new TypeError("URLSearchParams: each init pair needs exactly two items");
          }
          this._list.push(tuple);
        }
      }
    } else {
      // The USVString branch uses ToString, which throws for Symbols.
      this._list = formDecode(urlUSVString(init));
    }
  }
  _changed() {
    if (this._onchange) this._onchange();
  }
  _reset(search) {
    this._list = formDecode(search);
  }
  append(name, value) {
    this._list.push([urlUSVString(name), urlUSVString(value)]);
    this._changed();
  }
  delete(name, value = undefined) {
    name = urlUSVString(name);
    if (value !== undefined) value = urlUSVString(value);
    this._list = this._list.filter(([k, v]) => k !== name || (value !== undefined && v !== value));
    this._changed();
  }
  get(name) {
    name = urlUSVString(name);
    const hit = this._list.find(([k]) => k === name);
    return hit ? hit[1] : null;
  }
  getAll(name) {
    name = urlUSVString(name);
    return this._list.filter(([k]) => k === name).map(([, v]) => v);
  }
  has(name, value = undefined) {
    name = urlUSVString(name);
    if (value !== undefined) value = urlUSVString(value);
    return this._list.some(([k, v]) => k === name && (value === undefined || v === value));
  }
  set(name, value) {
    name = urlUSVString(name);
    value = urlUSVString(value);
    const i = this._list.findIndex(([k]) => k === name);
    if (i >= 0) {
      this._list[i][1] = value;
      this._list = this._list.filter(([k], j) => k !== name || j <= i);
    } else {
      this._list.push([name, value]);
    }
    this._changed();
  }
  sort() {
    // Stable by key (Array.prototype.sort is stable in the engine).
    this._list.sort((a, b) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0));
    this._changed();
  }
  forEach(fn, thisArg) {
    for (let index = 0; index < this._list.length; index++) {
      const [name, value] = this._list[index];
      fn.call(thisArg, value, name, this);
    }
  }
  entries() {
    return searchParamsIterator(this, "entry");
  }
  keys() {
    return searchParamsIterator(this, "key");
  }
  values() {
    return searchParamsIterator(this, "value");
  }
  [Symbol.iterator]() {
    return this.entries();
  }
  [Symbol.for("nodejs.util.inspect.custom")](depth, options, inspect) {
    // A proxy wrapping the params is not the registered instance. Leave it to the
    // ordinary formatter, which can inspect the target without triggering traps.
    if (!uncloneableObjects.has(this)) return this;
    if (depth < 0) return "[Object]";
    // Avoid getters. If the backing data has been replaced, fall back to ordinary inspection.
    const data = (obj, key) => Object.getOwnPropertyDescriptor(obj, key)?.value;
    const list = data(this, "_list");
    if (!Array.isArray(list)) return this;
    const proto = Object.getPrototypeOf(this);
    const ctor = proto && data(proto, "constructor");
    const name = typeof ctor === "function" && data(ctor, "name");
    const label = typeof name === "string" ? name : "URLSearchParams";
    if (!list.length) return `${label} {}`;
    // A Map would lose repeated keys. Node measures only the pairs against breakLength.
    const pairs = [];
    for (let i = 0; i < list.length; i++) {
      const pair = data(list, i);
      if (!Array.isArray(pair)) return this;
      const key = data(pair, 0), value = data(pair, 1);
      if (typeof key !== "string" || typeof value !== "string") return this;
      pairs.push(`${inspect(key, options)} => ${inspect(value, options)}`);
    }
    const line = pairs.join(", ");
    if (line.length > options.breakLength) return `${label} {\n  ${pairs.join(",\n  ")} }`;
    return `${label} { ${line} }`;
  }
  get size() {
    return this._list.length;
  }
  toString() {
    return formEncode(this._list);
  }
}

// The schemes whose paths treat a backslash as a slash.
const SPECIAL_SCHEMES = new Set(["http", "https", "ws", "wss", "ftp", "file"]);

const urlSetterText = (v) => urlUSVString(v).replace(/[\t\n\r]/g, "");
const encodeUserinfo = (v) =>
  urlUSVString(v).replace(/[^!$%&'()*+,\-.\w~]/gu, encodeURIComponent);
// The digits at the start of the text, or undefined when they are no port number.
function portDigits(text) {
  const digits = /^[0-9]+/.exec(text)?.[0];
  return digits !== undefined && Number(digits) <= 65535 ? digits : undefined;
}
// Escape characters that reparsing the recomposed href would trim or treat as a delimiter.
function encodeSuffix(text, isQuery, isSpecial) {
  return text
    .replace(/[\t\n\r]/g, "")
    .replace(/[\x00-\x20\x7f"#<>`']|[^\x21-\x7e]/gu, (ch) => {
      if (ch === "#" && !isQuery) return ch;
      if (ch === "`" && isQuery) return ch;
      if (ch === "'") return isSpecial ? "%27" : ch;
      return encodeURIComponent(ch);
    });
}

// Object URLs are scoped to the creating realm. Revoking a URL only
// removes the lookup, leaving responses already created from it intact.
const objectURLs = new Map();
function resolveBlobURL(id) {
  return objectURLs.get(String(id).split("#", 1)[0]);
}

class URL {
  static createObjectURL(blob) {
    if (!(blob instanceof Blob) || !blob[kBlobBytes]) throw new TypeError("Expected a Blob");
    const id = "blob:nodedata:" + __crypto.uuid();
    objectURLs.set(id, blob);
    return id;
  }
  static revokeObjectURL(id) {
    objectURLs.delete(String(id));
  }
  static [Symbol.for("lumen.resolveObjectURL")](id) {
    return resolveBlobURL(id);
  }
  constructor(input, base) {
    uncloneableObjects.add(this);
    Object.defineProperties(this, {
      _c: { value: __url.parse(input, base), writable: true, configurable: true },
      _searchParams: { value: null, writable: true, configurable: true },
    });
  }
  _recompose(patch) {
    const c = { ...this._c, ...patch };
    let href = `${c.scheme}:`;
    if (c.hasAuthority) {
      href += "//";
      if (c.username !== "" || c.password !== "") {
        href += c.username;
        if (c.password !== "") href += `:${c.password}`;
        href += "@";
      }
      href += c.host;
      if (c.port !== "") href += `:${c.port}`;
    } else if (c.path.startsWith("//")) {
      href += "/.";
    }
    href += c.path + c.query + c.fragment;
    this._c = __url.parse(href, undefined);
    if (this._searchParams) this._searchParams._reset(this._c.query);
  }
  get href() {
    return this._c.href;
  }
  set href(v) {
    this._c = __url.parse(v, undefined);
    if (this._searchParams) this._searchParams._reset(this._c.query);
  }
  get origin() {
    return this._c.origin;
  }
  get protocol() {
    return `${this._c.scheme}:`;
  }
  // The setters ignore a value that doesn't fit, they never throw for it.
  set protocol(v) {
    const match = /^([a-z][a-z0-9+.-]*)(?::|$)/i.exec(urlSetterText(v));
    if (!match) return;
    const scheme = match[1].toLowerCase();
    const { scheme: current, host, port, username, password } = this._c;
    if (SPECIAL_SCHEMES.has(scheme) !== SPECIAL_SCHEMES.has(current)) return;
    if (scheme === "file" && (username || password || port)) return;
    if (current === "file" && host === "") return;
    this._recompose({ scheme });
  }
  get username() {
    return this._c.username;
  }
  set username(v) {
    v = encodeUserinfo(v);
    if (this._c.host && this._c.scheme !== "file") this._recompose({ username: v });
  }
  get password() {
    return this._c.password;
  }
  set password(v) {
    v = encodeUserinfo(v);
    if (this._c.host && this._c.scheme !== "file") this._recompose({ password: v });
  }
  get host() {
    return this._c.port === "" ? this._c.host : `${this._c.host}:${this._c.port}`;
  }
  set host(v) {
    this._setHost(v, true);
  }
  _setHost(v, withPort) {
    v = urlSetterText(v);
    const c = this._c;
    if (!c.hasAuthority && !c.path.startsWith("/")) return;
    const special = SPECIAL_SCHEMES.has(c.scheme);
    // The host ends where a path, a query or a fragment would start.
    const [authority] = v.split(special ? /[/?#\\]/ : /[/?#]/, 1);
    const match = /^(\[[^\]]*\]|[^:]*)(?::(.*))?$/s.exec(authority);
    if (!match || match[1].includes("@")) return;
    const [, host, port] = match;
    if (port !== undefined && (!withPort || host === "" || c.scheme === "file")) return;
    if (host === "" && (c.username || c.password || c.port || (special && c.scheme !== "file"))) return;
    const patch = { host, hasAuthority: true };
    const number = port && portDigits(port);
    if (number) patch.port = number;
    try {
      this._recompose(patch);
    } catch {
      // Not a valid host.
    }
  }
  get hostname() {
    return this._c.host;
  }
  set hostname(v) {
    this._setHost(v, false);
  }
  get port() {
    return this._c.port;
  }
  set port(v) {
    v = urlUSVString(v);
    if (!this._c.host || this._c.scheme === "file") return;
    if (v === "") {
      this._recompose({ port: "" });
      return;
    }
    const port = portDigits(v.replace(/[\t\n\r]/g, ""));
    if (port !== undefined) this._recompose({ port });
  }
  get pathname() {
    return this._c.path;
  }
  set pathname(v) {
    v = urlUSVString(v);
    const { scheme, hasAuthority, path } = this._c;
    // An opaque path (`mailto:a@b`) cannot be replaced.
    if (!hasAuthority && !path.startsWith("/")) return;
    v = v.replace(/[\t\n\r]/g, "");
    if (SPECIAL_SCHEMES.has(scheme)) v = v.replace(/\\/g, "/");
    // The value is only ever a path, so whatever could end it early is encoded: `?`, `#`, and the spaces that parsing
    // the new URL would trim. These are all the characters that a path can't hold. Existing escapes are kept.
    v = v.replace(/[^!$-;=@-\]_a-z|~]/gu, encodeURIComponent);
    this._recompose({ path: (v === "" && hasAuthority) || v.startsWith("/") ? v : `/${v}` });
  }
  get search() {
    return this._c.query.length > 1 ? this._c.query : "";
  }
  set search(v) {
    v = urlUSVString(v);
    if (v === "") {
      this._recompose({ query: "" });
      return;
    }
    const raw = v.startsWith("?") ? v.slice(1) : v;
    const query = encodeSuffix(raw, true, SPECIAL_SCHEMES.has(this._c.scheme));
    this._recompose({ query: `?${query}` });
  }
  get hash() {
    return this._c.fragment.length > 1 ? this._c.fragment : "";
  }
  set hash(v) {
    v = urlUSVString(v);
    if (v === "") {
      this._recompose({ fragment: "" });
      return;
    }
    const raw = v.startsWith("#") ? v.slice(1) : v;
    const fragment = encodeSuffix(raw, false, false);
    this._recompose({ fragment: `#${fragment}` });
  }
  get searchParams() {
    if (!this._searchParams) {
      const sp = new URLSearchParams(this._c.query);
      sp._onchange = () => {
        const q = sp.toString();
        // Bypass _recompose's param reset: the list is already current.
        const saved = this._searchParams;
        this._searchParams = null;
        this._recompose({ query: q === "" ? "" : `?${q}` });
        this._searchParams = saved;
      };
      this._searchParams = sp;
    }
    return this._searchParams;
  }
  [Symbol.for("nodejs.util.inspect.custom")](depth, options, inspect) {
    if (!uncloneableObjects.has(this)) return this;
    const data = (obj, key) => Object.getOwnPropertyDescriptor(obj, key)?.value;
    const proto = Object.getPrototypeOf(this);
    const ctor = proto && data(proto, "constructor");
    const name = typeof ctor === "function" && data(ctor, "name");
    const label = typeof name === "string" ? name : "URL";
    if (depth < 0) return label === "URL" ? "URL {}" : label + " [URL] {}";
    // Print the URL's public components rather than its backing record. Read the
    // parsed data directly: inspection needn't call overridden URL accessors
    // or initialize the live searchParams cache.
    const components = data(this, "_c");
    if (!components || typeof components !== "object") return this;
    const c = {};
    for (const key of ["href", "origin", "scheme", "username", "password", "host", "port", "path", "query", "fragment"]) {
      const value = data(components, key);
      if (typeof value !== "string") return this;
      c[key] = value;
    }
    return label + " " + inspect({
      href: c.href,
      origin: c.origin,
      protocol: c.scheme + ":",
      username: c.username,
      password: c.password,
      host: c.port === "" ? c.host : c.host + ":" + c.port,
      hostname: c.host,
      port: c.port,
      pathname: c.path,
      search: c.query.length > 1 ? c.query : "",
      searchParams: new URLSearchParams(c.query),
      hash: c.fragment.length > 1 ? c.fragment : "",
    }, { ...options, depth });
  }
  toString() {
    return this.href;
  }
  toJSON() {
    return this.href;
  }
  static canParse(input, base) {
    input = urlUSVString(input);
    if (base !== undefined) base = urlUSVString(base);
    try {
      new URL(input, base);
      return true;
    } catch {
      return false;
    }
  }
  static parse(input, base) {
    input = urlUSVString(input);
    if (base !== undefined) base = urlUSVString(base);
    try {
      return new URL(input, base);
    } catch {
      return null;
    }
  }
}

globalThis.URLSearchParams = URLSearchParams;
globalThis.URL = URL;
