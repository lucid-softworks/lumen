// node:path — posix and win32 implementations; the default export follows the host platform.

function makePath(sep, isWin) {
  const isAbs = isWin
    ? (p) => /^([a-zA-Z]:[\\/]|[\\/][\\/]|[\\/])/.test(p)
    : (p) => p.startsWith("/");

  const splitRe = isWin ? /[\\/]+/ : /\/+/;

  // ---- matchesGlob ------------------------------------------------------------------------------
  // Minimatch-compatible subset: *, ?, [...] (with ! / ^ negation), {a,b}, and ** as a whole
  // segment. Like Node (windowsPathsNoEscape), backslashes in the PATTERN are separators, not
  // escapes; wildcards don't match a leading dot; ** never crosses a dot segment and, when
  // trailing, must match at least one segment. Braces spanning a '/' are not supported.
  const GLOBSTAR = Symbol("globstar");
  const escRe = (ch) => (".*+?^${}()|[]\\".includes(ch) ? "\\" + ch : ch);

  function segToRegExp(seg) {
    let re = "";
    let braceDepth = 0;
    let i = 0;
    while (i < seg.length) {
      const c = seg[i];
      if (c === "*") { re += "[^/]*"; i++; continue; }
      if (c === "?") { re += "[^/]"; i++; continue; }
      if (c === "[") {
        let close = i + 1;
        const neg = seg[close] === "!" || seg[close] === "^";
        if (neg) close++;
        let cls = "";
        while (close < seg.length) {
          if (seg[close] === "]" && cls) break;
          // Consume the nested closing bracket as part of the POSIX token.
          if (seg.startsWith("[:print:]", close)) {
            cls += "\\x20-\\x7e";
            close += "[:print:]".length;
          } else {
            const ch = seg[close++];
            cls += "\\]^".includes(ch) ? "\\" + ch : ch;
          }
        }
        if (close === seg.length) { re += "\\["; i++; continue; }
        re += "[" + (neg ? "^" : "") + cls + "]";
        i = close + 1;
        continue;
      }
      if (c === "{" && /^[^}]*,[^}]*}/.test(seg.slice(i + 1))) { braceDepth++; re += "(?:"; i++; continue; }
      if (c === "}" && braceDepth > 0) { braceDepth--; re += ")"; i++; continue; }
      if (c === "," && braceDepth > 0) { re += "|"; i++; continue; }
      re += escRe(c);
      i++;
    }
    return new RegExp("^" + (seg[0] === "." ? "" : "(?!\\.)") + re + "$");
  }

  function matchSegs(pSegs, pi, gSegs, gi) {
    while (gi < gSegs.length) {
      const g = gSegs[gi];
      if (g === GLOBSTAR) {
        if (gi === gSegs.length - 1) {
          if (pi >= pSegs.length) return false; // trailing ** needs something to match
          for (; pi < pSegs.length; pi++) if (pSegs[pi].startsWith(".")) return false;
          return true;
        }
        for (let k = pi; k <= pSegs.length; k++) {
          if (matchSegs(pSegs, k, gSegs, gi + 1)) return true;
          if (k < pSegs.length && pSegs[k].startsWith(".")) break;
        }
        return false;
      }
      if (pi >= pSegs.length || !g.test(pSegs[pi])) return false;
      pi++;
      gi++;
    }
    return pi === pSegs.length;
  }

  const path = {
    sep,
    delimiter: isWin ? ";" : ":",
    isAbsolute: isAbs,
    basename(p, ext) {
      if (ext !== undefined && typeof ext !== "string")
        throw Object.assign(new TypeError('The "suffix" argument must be of type string'), { code: "ERR_INVALID_ARG_TYPE" });
      if (typeof p !== "string")
        throw Object.assign(new TypeError('The "path" argument must be of type string'), { code: "ERR_INVALID_ARG_TYPE" });
      if (p === ext) return "";
      let base;
      if (isWin) {
        // The drive designator is not part of the final component, even without a separator.
        const tail = /^[A-Za-z]:/.test(p) ? p.slice(2) : p;
        const parts = tail.split(splitRe).filter((x) => x !== "");
        base = parts.length ? parts[parts.length - 1] : "";
      } else {
        base = __node.pathBasenamePosix(p);
      }
      if (ext && base.endsWith(ext) && base !== ext) base = base.slice(0, -ext.length);
      return base;
    },
    extname(p) {
      const base = path.basename(String(p));
      const i = base.lastIndexOf(".");
      return i <= 0 || base === ".." ? "" : base.slice(i);
    },
    format(obj) {
      const dir = obj.dir || obj.root || "";
      const ext = obj.ext || "";
      const base = obj.base || (obj.name || "") + (ext && !ext.startsWith(".") ? "." : "") + ext;
      if (!dir) return base;
      return dir === obj.root ? dir + base : dir + sep + base;
    },
    relative(from, to) {
      from = path.resolve(from);
      to = path.resolve(to);
      return from === to ? "" : __node.pathRelativePosix(from, to);
    },
    matchesGlob(p, pattern) {
      if (typeof p !== "string") throw new TypeError('The "path" argument must be of type string');
      if (typeof pattern !== "string") throw new TypeError('The "pattern" argument must be of type string');
      const gSegs = pattern.replace(/\\/g, "/").split("/").map((s) => (s === "**" ? GLOBSTAR : segToRegExp(s)));
      const pSegs = (isWin ? p.replace(/\\/g, "/") : p).split("/");
      return matchSegs(pSegs, 0, gSegs, 0);
    },
    // Only win32 has a long-path form.
    toNamespacedPath: (p) => p,
  };
  path._makeLong = path.toNamespacedPath; // legacy alias Node still exports
  return path;
}

function parsePosix(path) {
  if (typeof path !== "string") {
    throw new TypeError(`The "path" argument must be of type string. Received ${typeof path}`);
  }
  const ret = { root: "", dir: "", base: "", ext: "", name: "" };
  if (path.length === 0) return ret;
  const isAbsolute = path.charCodeAt(0) === 47;
  let start;
  if (isAbsolute) {
    ret.root = "/";
    start = 1;
  } else {
    start = 0;
  }
  let startDot = -1;
  let startPart = 0;
  let end = -1;
  let matchedSlash = true;
  let i = path.length - 1;
  let preDotState = 0;

  for (; i >= start; --i) {
    const code = path.charCodeAt(i);
    if (code === 47) {
      if (!matchedSlash) {
        startPart = i + 1;
        break;
      }
      continue;
    }
    if (end === -1) {
      matchedSlash = false;
      end = i + 1;
    }
    if (code === 46) {
      if (startDot === -1) startDot = i;
      else if (preDotState !== 1) preDotState = 1;
    } else if (startDot !== -1) {
      preDotState = -1;
    }
  }

  if (end !== -1) {
    const startIdx = startPart === 0 && isAbsolute ? 1 : startPart;
    if (
      startDot === -1 ||
      preDotState === 0 ||
      (preDotState === 1 && startDot === end - 1 && startDot === startPart + 1)
    ) {
      ret.base = ret.name = path.slice(startIdx, end);
    } else {
      ret.name = path.slice(startIdx, startDot);
      ret.base = path.slice(startIdx, end);
      ret.ext = path.slice(startDot, end);
    }
  }

  if (startPart > 0) ret.dir = path.slice(0, startPart - 1);
  else if (isAbsolute) ret.dir = "/";
  return ret;
}

const posix = makePath("/", false);
// These lexical operations need no JS callbacks. Keep their public wrappers and names
// while avoiding arrays of path segments and intermediate JS strings on each call.
Object.assign(posix, {
  normalize(p) { return __node.pathNormalizePosix(p); },
  join(...paths) { return __node.pathJoinPosix(...paths); },
  resolve(...paths) { return __node.pathResolvePosix(...paths); },
  dirname(p) { return __node.pathDirnamePosix(p); },
  parse: parsePosix,
});
const win32 = makePath("\\", true);

// Split off the Win32 prefix. `device` is a drive (`C:`) or a UNC share, `end` is the offset of the
// remaining path, and `absolute` is false for drive-relative paths such as `C:file`.
function win32Root(p) {
  if (/^[\\/]/.test(p)) {
    const unc = /^[\\/]{2}([^\\/]+)[\\/]+([^\\/]+)[\\/]?/.exec(p);
    if (unc) return { device: `\\\\${unc[1]}\\${unc[2]}`, absolute: true, end: unc[0].length };
    return { device: "", absolute: true, end: 1 };
  }
  if (/^[A-Za-z]:/.test(p)) {
    const absolute = /^[\\/]/.test(p.slice(2));
    return { device: p.slice(0, 2), absolute, end: absolute ? 3 : 2 };
  }
  return { device: "", absolute: false, end: 0 };
}

// Names that Windows opens as a device in any directory. The superscript digits count too.
const WIN32_RESERVED = /^(?:CON|PRN|AUX|NUL|(?:COM|LPT)[1-9\xb9\xb2\xb3]):/i;

// Normalizing treats `\\?` and `\\.` as the whole device. dirname and parse, like Node, do not.
function win32Device(p) {
  const root = win32Root(p);
  if (!/^\\\\[?.]\\/.test(root.device)) return root;
  return { device: root.device.slice(0, 3), absolute: true, end: 4 };
}

function win32Segments(tail, absolute) {
  const out = [];
  for (const part of tail.split(/[\\/]+/)) {
    if (part === "" || part === ".") continue;
    if (part !== "..") out.push(part);
    else if (out.length && out[out.length - 1] !== "..") out.pop();
    else if (!absolute) out.push(part);
  }
  return out.join("\\");
}

Object.assign(win32, {
  normalize(p) {
    p = String(p);
    if (p === "") return ".";
    let { device, absolute, end } = win32Device(p);
    // Keep `CON:` whole, so that a following `..` can't remove it.
    const reserved = end === 0 && WIN32_RESERVED.exec(p);
    if (reserved) {
      device = reserved[0];
      end = device.length;
    }
    let tail = win32Segments(p.slice(end), absolute);
    if (tail === "" && !absolute) tail = ".";
    if (tail !== "" && /[\\/]$/.test(p.slice(end))) tail += "\\";
    // Removing segments must not turn a relative path into a drive or device path.
    if (!absolute && device === "" && (/^[A-Za-z]:/.test(tail) || /:([\\/]|$)/.test(p))) tail = `.\\${tail}`;
    // The prefix makes it a file in the current directory instead of the device.
    return (reserved ? ".\\" : "") + device + (absolute ? "\\" : "") + tail;
  },
  join(...args) {
    const parts = args.filter((a) => a != null && a !== "").map(String);
    if (parts.length === 0) return ".";
    let joined = parts.join("\\");
    // Only a first argument that already starts a UNC path may produce one.
    if (!/^[\\/]{2}[^\\/]/.test(parts[0])) joined = joined.replace(/^[\\/]{2,}/, "\\");
    // Like Node, leave a path with a reserved name in any part as written.
    if (joined.split(/[\\/]/).some((part) => WIN32_RESERVED.test(part))) return joined.replace(/\//g, "\\");
    return win32.normalize(joined);
  },
  resolve(...args) {
    let device = "";
    let tail = "";
    let absolute = false;
    for (let i = args.length - 1; i >= -1 && !(absolute && device); i--) {
      let p;
      if (i >= 0) {
        p = String(args[i]);
        if (p === "") continue;
      } else {
        // Windows keeps a working directory per drive in hidden `=C:` variables.
        p = (device && process.env[`=${device}`]) || process.cwd();
        const current = win32Root(p).device;
        // Another drive's directory does not apply, but a POSIX one has no drive and is kept.
        if (device && current && current.toLowerCase() !== device.toLowerCase()) p = `${device}\\`;
      }
      const root = win32Device(p);
      if (root.device) {
        if (device && root.device.toLowerCase() !== device.toLowerCase()) continue;
        device = device || root.device;
      }
      if (!absolute) {
        tail = `${p.slice(root.end)}\\${tail}`;
        absolute = root.absolute;
      }
    }
    return device + (absolute ? "\\" : "") + win32Segments(tail, absolute) || ".";
  },
  dirname(p) {
    p = String(p);
    const { end } = win32Root(p);
    const rest = p.slice(end).replace(/[\\/]+$/, "");
    const cut = rest.search(/[\\/][^\\/]*$/);
    // Like Node, drop one separator and leave the rest of the parent as written.
    return p.slice(0, end) + (cut < 0 ? "" : rest.slice(0, cut)) || ".";
  },
  parse(p) {
    const { end } = win32Root(p);
    const root = p.slice(0, end);
    const rest = p.slice(end).replace(/[\\/]+$/, "");
    const cut = rest.search(/[\\/][^\\/]*$/);
    const base = rest.slice(cut + 1);
    const dot = base.lastIndexOf(".");
    const ext = dot <= 0 || base === ".." ? "" : base.slice(dot);
    return {
      root,
      dir: cut < 0 ? root : root + rest.slice(0, cut),
      base,
      ext,
      name: ext ? base.slice(0, -ext.length) : base,
    };
  },
  relative(from, to) {
    const source = win32.resolve(from);
    const target = win32.resolve(to);
    const a = source.split("\\").filter(Boolean);
    const b = target.split("\\").filter(Boolean);
    let i = 0;
    while (i < a.length && i < b.length && a[i].toLowerCase() === b[i].toLowerCase()) i++;
    // Nothing in common means another drive or server, which no relative path can reach.
    if (i === 0 && a.length && b.length) return target;
    const out = [...a.slice(i).map(() => ".."), ...b.slice(i)].join("\\");
    // A target below `from` keeps the separator that ends its UNC root.
    return i > 0 && i === a.length && i < b.length && target.endsWith("\\") ? `${out}\\` : out;
  },
  toNamespacedPath(p) {
    if (typeof p !== "string" || p === "") return p;
    const resolved = win32.resolve(p);
    if (resolved.length <= 2) return p;
    if (/^\\\\[^?.]/.test(resolved)) return `\\\\?\\UNC\\${resolved.slice(2)}`;
    return /^[A-Za-z]:\\/.test(resolved) ? `\\\\?\\${resolved}` : resolved;
  },
});
win32._makeLong = win32.toNamespacedPath;
posix.posix = posix;
posix.win32 = win32;
win32.posix = posix;
win32.win32 = win32;

const isWindows = os_platform_is_win();
__builtins.set("path", isWindows ? win32 : posix);
// `path.posix` / `path.win32` are also require-able as their own submodules — the *same* objects,
// so `require('path/posix') === require('path').posix`.
__builtins.set("path/posix", posix);
__builtins.set("path/win32", win32);

function os_platform_is_win() {
  // __os.info() is available (os.js runs after this file? no — before). Use the raw op.
  return __os.info().platform === "win32";
}
