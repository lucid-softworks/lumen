// URL + URLSearchParams over the native parser. Setters recompose + reparse, so every
// mutation goes through the same validation as the constructor.

function formDecode(s) {
  const out = [];
  if (s.startsWith("?")) s = s.slice(1);
  if (s === "") return out;
  for (const part of s.split("&")) {
    if (part === "") continue;
    const eq = part.indexOf("=");
    const rawK = eq >= 0 ? part.slice(0, eq) : part;
    const rawV = eq >= 0 ? part.slice(eq + 1) : "";
    const dec = (x) => {
      x = x.replace(/\+/g, " ");
      try {
        return decodeURIComponent(x);
      } catch {
        return x; // stray %: keep verbatim rather than throw (form parsing never throws)
      }
    };
    out.push([dec(rawK), dec(rawV)]);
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
    this._list = [];
    this._onchange = null;
    if (typeof init === "string") {
      this._list = formDecode(init);
    } else if (init instanceof URLSearchParams) {
      this._list = init._list.map((p) => [...p]);
    } else if (init && (typeof init === "object" || typeof init === "function")) {
      const iterator = init[Symbol.iterator];
      if (iterator == null) {
        for (const k of Object.keys(init)) this._list.push([k, String(init[k])]);
      } else {
        // Reuse the retrieved method with its original receiver.
        const entries = { [Symbol.iterator]: () => Reflect.apply(iterator, init, []) };
        for (const pair of entries) {
          const tuple = [];
          if (pair !== null && (typeof pair === "object" || typeof pair === "function")) {
            // Convert each item before advancing the iterator, which can mutate it.
            for (const item of pair) tuple.push(String(item));
          }
          if (tuple.length !== 2) {
            throw new TypeError("URLSearchParams: each init pair needs exactly two items");
          }
          this._list.push(tuple);
        }
      }
    } else {
      // The USVString branch uses ToString, which throws for Symbols.
      this._list = formDecode(`${init}`);
    }
  }
  _changed() {
    if (this._onchange) this._onchange();
  }
  _reset(search) {
    this._list = formDecode(search);
  }
  append(name, value) {
    this._list.push([String(name), String(value)]);
    this._changed();
  }
  delete(name, value = undefined) {
    name = String(name);
    if (value !== undefined) value = String(value);
    this._list = this._list.filter(([k, v]) => k !== name || (value !== undefined && v !== value));
    this._changed();
  }
  get(name) {
    name = String(name);
    const hit = this._list.find(([k]) => k === name);
    return hit ? hit[1] : null;
  }
  getAll(name) {
    name = String(name);
    return this._list.filter(([k]) => k === name).map(([, v]) => v);
  }
  has(name, value = undefined) {
    name = String(name);
    if (value !== undefined) value = String(value);
    return this._list.some(([k, v]) => k === name && (value === undefined || v === value));
  }
  set(name, value) {
    name = String(name);
    const i = this._list.findIndex(([k]) => k === name);
    if (i >= 0) {
      this._list[i][1] = String(value);
      this._list = this._list.filter(([k], j) => k !== name || j <= i);
    } else {
      this._list.push([name, String(value)]);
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
  get size() {
    return this._list.length;
  }
  toString() {
    return formEncode(this._list);
  }
}

// The schemes whose paths treat a backslash as a slash.
const SPECIAL_SCHEMES = new Set(["http", "https", "ws", "wss", "ftp", "file"]);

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
    this._c = __url.parse(String(input), base === undefined ? undefined : String(base));
    this._searchParams = null;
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
    this._c = __url.parse(String(v), undefined);
    if (this._searchParams) this._searchParams._reset(this._c.query);
  }
  get origin() {
    return this._c.origin;
  }
  get protocol() {
    return `${this._c.scheme}:`;
  }
  get username() {
    return this._c.username;
  }
  get password() {
    return this._c.password;
  }
  get host() {
    return this._c.port === "" ? this._c.host : `${this._c.host}:${this._c.port}`;
  }
  get hostname() {
    return this._c.host;
  }
  set hostname(v) {
    const host = String(v);
    const c = this._c;
    if (!c.hasAuthority && !c.path.startsWith("/")) return;
    if (host === "" && (c.username || c.password || c.port ||
        (c.scheme !== "file" && SPECIAL_SCHEMES.has(c.scheme)))) return;
    this._recompose({ host, hasAuthority: true });
  }
  get port() {
    return this._c.port;
  }
  set port(v) {
    const port = String(v);
    if (!this._c.host || this._c.scheme === "file") return;
    this._recompose({ port });
  }
  get pathname() {
    return this._c.path;
  }
  set pathname(v) {
    v = String(v);
    const { scheme, hasAuthority, path } = this._c;
    // An opaque path (`mailto:a@b`) cannot be replaced.
    if (!hasAuthority && !path.startsWith("/")) return;
    v = v.toWellFormed().replace(/[\t\n\r]/g, "");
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
    v = String(v);
    this._recompose({ query: v === "" || v.startsWith("?") ? v : `?${v}` });
  }
  get hash() {
    return this._c.fragment.length > 1 ? this._c.fragment : "";
  }
  set hash(v) {
    v = String(v);
    this._recompose({ fragment: v === "" || v.startsWith("#") ? v : `#${v}` });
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
  toString() {
    return this.href;
  }
  toJSON() {
    return this.href;
  }
  static canParse(input, base) {
    try {
      new URL(input, base);
      return true;
    } catch {
      return false;
    }
  }
  static parse(input, base) {
    try {
      return new URL(input, base);
    } catch {
      return null;
    }
  }
}

globalThis.URLSearchParams = URLSearchParams;
globalThis.URL = URL;
