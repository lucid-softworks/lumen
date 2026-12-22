// node:path — posix and win32 implementations; the default export follows the host platform.

function makePath(sep, isWin) {
  const isAbs = isWin
    ? (p) => /^([a-zA-Z]:[\\/]|[\\/][\\/]|[\\/])/.test(p)
    : (p) => p.startsWith("/");

  function normalizeArray(parts, allowAboveRoot) {
    const res = [];
    for (const p of parts) {
      if (p === "" || p === ".") continue;
      if (p === "..") {
        if (res.length && res[res.length - 1] !== "..") res.pop();
        else if (allowAboveRoot) res.push("..");
      } else {
        res.push(p);
      }
    }
    return res;
  }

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
    normalize(p) {
      p = String(p);
      if (p.length === 0) return ".";
      const absolute = isAbs(p);
      const trailing = /[\\/]$/.test(p);
      let parts = normalizeArray(p.split(splitRe), !absolute).join(sep);
      if (!parts && !absolute) parts = ".";
      if (parts && trailing) parts += sep;
      return (absolute ? sep : "") + parts;
    },
    join(...args) {
      const joined = args.filter((a) => a != null && a !== "").join(sep);
      return joined === "" ? "." : path.normalize(joined);
    },
    resolve(...args) {
      let resolved = "";
      let absolute = false;
      for (let i = args.length - 1; i >= 0 && !absolute; i--) {
        const p = i >= 0 ? String(args[i]) : "";
        if (p === "") continue;
        resolved = p + sep + resolved;
        absolute = isAbs(p);
      }
      if (!absolute) resolved = (isWin ? "" : process.cwd()) + sep + resolved;
      const parts = normalizeArray(resolved.split(splitRe), !absolute).join(sep);
      return absolute ? sep + parts : parts || ".";
    },
    dirname(p) {
      p = String(p);
      const parts = p.split(splitRe);
      while (parts.length && parts[parts.length - 1] === "") parts.pop();
      if (parts.length <= 1) return isAbs(p) ? sep : ".";
      parts.pop();
      const d = parts.join(sep);
      return d === "" ? (isAbs(p) ? sep : ".") : d;
    },
    basename(p, ext) {
      p = String(p);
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
    parse(p) {
      const root = isAbs(p) ? sep : "";
      const dir = splitRe.test(p.replace(isWin ? /[\\/]+$/ : /\/+$/, "")) || root ? path.dirname(p) : "";
      const base = path.basename(p);
      const ext = path.extname(base);
      return { root, dir, base, ext, name: ext ? base.slice(0, -ext.length) : base };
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
      if (from === to) return "";
      if (!isWin && typeof from === "string" && typeof to === "string")
        return __node.pathRelativePosix(from, to);
      const fromParts = from.split(splitRe).filter(Boolean);
      const toParts = to.split(splitRe).filter(Boolean);
      let i = 0;
      while (i < fromParts.length && i < toParts.length && fromParts[i] === toParts[i]) i++;
      const up = fromParts.slice(i).map(() => "..");
      return [...up, ...toParts.slice(i)].join(sep) || ".";
    },
    matchesGlob(p, pattern) {
      if (typeof p !== "string") throw new TypeError('The "path" argument must be of type string');
      if (typeof pattern !== "string") throw new TypeError('The "pattern" argument must be of type string');
      const gSegs = pattern.replace(/\\/g, "/").split("/").map((s) => (s === "**" ? GLOBSTAR : segToRegExp(s)));
      const pSegs = (isWin ? p.replace(/\\/g, "/") : p).split("/");
      return matchSegs(pSegs, 0, gSegs, 0);
    },
    // Long-path form on win32 (\\?\C:\… / \\?\UNC\…); a pass-through on posix. Unlike Node we
    // prefix without resolving against the (posix) cwd.
    toNamespacedPath(p) {
      if (!isWin || typeof p !== "string" || p.length === 0) return p;
      if (p.startsWith("\\\\?\\") || p.startsWith("\\\\.\\")) return p;
      if (/^[a-zA-Z]:[\\/]/.test(p)) return "\\\\?\\" + p;
      if (/^[\\/][\\/]/.test(p)) return "\\\\?\\UNC\\" + p.slice(2);
      return p;
    },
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
